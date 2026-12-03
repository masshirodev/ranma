//! The tmux shim: a small, stated subset of tmux, answered in ranma's terms,
//! for programs that drive tmux to open panes of their own (Claude Code's
//! agent teams, above all).
//!
//! `ranma tmux-shim -- CMD` runs CMD with a `tmux` first on its PATH that is
//! this binary, and with `TMUX` and `TMUX_PANE` naming the ranma it runs in
//! and the pane it ran from. Called as `tmux`, the binary checks whom the call
//! is for: one whose `TMUX` (or `-S`) names this ranma is answered here, and
//! anything else goes to the next `tmux` on PATH, so a real tmux keeps working.
//!
//! The map: the tmux session is the ranma session the caller is in, window
//! `@N` is workspace N of it (the scratchpad is `@0`), pane `%N` is ranma pane
//! N. Nothing reaches another session. What is supported is the list in
//! `doc/DESIGN.md` ("The tmux shim"); an unknown command or flag fails with an
//! error naming it, and every call that is not answered in full is logged
//! (command and flags only, never text) to `~/.cache/ranma/tmux-shim.log`.
//! That log is the list of what to add next, and nothing is added without it.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};

use crate::ipc::{self, OpenSpec, PaneInfo, PaneOp, SendInput};
use crate::keys::Chord;
use crate::layout::PaneId;

/// What the shim says it is. Old enough that tools do not expect anything
/// newer, new enough that they do not refuse it.
pub const VERSION: &str = "3.4";

/// Called as `tmux`: answer, or pass the call to the real tmux.
pub fn main_as_tmux(args: Vec<String>) -> ExitCode {
    let ours = std::env::var(ipc::ENV).ok();
    let tmux_env = std::env::var("TMUX").unwrap_or_default();
    if !is_for_us(&args, ours.as_deref(), &tmux_env) {
        return real_tmux(&args);
    }
    run(&args)
}

/// Whether a `tmux` call is for the ranma whose socket is `ours`: its `-S`
/// names that socket, or, with no `-S`, its `TMUX` does. A `-L` names a
/// server of the real tmux's, and outside ranma nothing is ours.
fn is_for_us(args: &[String], ours: Option<&str>, tmux_env: &str) -> bool {
    let ours = ours.filter(|s| !s.is_empty());
    let names_us = |s: &str| ours.is_some_and(|o| o == s);
    let (global, _) = split_global(args);
    match (&global.socket_path, &global.socket_name) {
        (_, Some(_)) => false,
        (Some(p), None) => names_us(p),
        (None, None) => names_us(tmux_env.split(',').next().unwrap_or("")),
    }
}

/// `ranma tmux ARGS`: the shim asked for by name, from any ranma pane.
pub fn run(args: &[String]) -> ExitCode {
    match run_inner(args, &mut Live) {
        Ok(out) => {
            print!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            // tmux's own style: the message alone, on stderr, status 1.
            eprintln!("{e:#}");
            ExitCode::FAILURE
        }
    }
}

/// `ranma tmux-shim [-- CMD...]`: run CMD (the shell when empty) with the
/// shim on its PATH. Returns only on failure; on success CMD replaces us.
pub fn launch(command: &[String]) -> Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    let sock = std::env::var(ipc::ENV)
        .ok()
        .filter(|s| !s.is_empty())
        .context("not inside ranma (RANMA_SOCKET is not set)")?;
    let pane = std::env::var("RANMA_PANE").context("not inside a ranma pane")?;
    let server = std::env::var("RANMA").unwrap_or_else(|_| "0".into());
    let dir = ipc::server_dir().join("tmux-bin");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let link = dir.join("tmux");
    let exe = std::env::current_exe().context("finding the ranma binary")?;
    if std::fs::read_link(&link).ok().as_deref() != Some(exe.as_path()) {
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&exe, &link)
            .with_context(|| format!("linking {}", link.display()))?;
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![dir.clone()];
    paths.extend(std::env::split_paths(&path).filter(|p| *p != dir));
    let (program, args) = match command.split_first() {
        Some((p, a)) => (p.clone(), a.to_vec()),
        None => (
            std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()),
            Vec::new(),
        ),
    };
    let err = std::process::Command::new(&program)
        .args(&args)
        .env("PATH", std::env::join_paths(paths)?)
        .env("TMUX", format!("{sock},{server},0"))
        .env("TMUX_PANE", format!("%{pane}"))
        .exec();
    bail!("running {program}: {err}")
}

/// The next `tmux` on PATH that is not this binary, run in our place.
fn real_tmux(args: &[String]) -> ExitCode {
    use std::os::unix::process::CommandExt;
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok());
    let found = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|d| d.join("tmux"))
            .find(|c| c.is_file() && c.canonicalize().ok() != me && is_executable(c))
    });
    let Some(tmux) = found else {
        eprintln!("tmux: not found (only ranma's shim is on PATH, and this call is not for it)");
        return ExitCode::from(127);
    };
    let err = std::process::Command::new(tmux)
        .arg0("tmux")
        .args(args)
        .exec();
    eprintln!("tmux: {err}");
    ExitCode::from(126)
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

// ---- parsing -------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
struct Global {
    socket_path: Option<String>,
    socket_name: Option<String>,
    version: bool,
}

/// tmux's own flags, before the command: `-S path`, `-L name`, `-V`, and a
/// few that change nothing here (`-2`, `-u`, `-f file`, `-N`).
fn split_global(args: &[String]) -> (Global, &[String]) {
    let mut g = Global::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-S" => {
                g.socket_path = args.get(i + 1).cloned();
                i += 2;
            }
            "-L" => {
                g.socket_name = args.get(i + 1).cloned();
                i += 2;
            }
            "-f" => i += 2,
            "-V" => {
                g.version = true;
                i += 1;
            }
            "-2" | "-u" | "-N" | "-q" => i += 1,
            _ => break,
        }
    }
    (g, &args[i.min(args.len())..])
}

/// One command's flags and arguments, by tmux's rules: flags first (letters
/// that may be grouped, `-abc`), those in `with_value` take the next word,
/// `--` ends them, and anything not a flag starts the arguments.
#[derive(Debug, Default, PartialEq)]
struct Parsed {
    flags: BTreeMap<char, Option<String>>,
    args: Vec<String>,
}

impl Parsed {
    fn has(&self, f: char) -> bool {
        self.flags.contains_key(&f)
    }
    fn value(&self, f: char) -> Option<&str> {
        self.flags.get(&f).and_then(|v| v.as_deref())
    }
}

fn parse_flags(cmd: &str, words: &[String], bare: &str, with_value: &str) -> Result<Parsed> {
    let mut p = Parsed::default();
    let mut i = 0;
    while i < words.len() {
        let w = &words[i];
        if w == "--" {
            i += 1;
            break;
        }
        let Some(letters) = w.strip_prefix('-').filter(|l| !l.is_empty()) else {
            break;
        };
        let mut chars = letters.chars();
        while let Some(c) = chars.next() {
            if bare.contains(c) {
                p.flags.insert(c, None);
            } else if with_value.contains(c) {
                let rest: String = chars.collect();
                let v = if rest.is_empty() {
                    i += 1;
                    words
                        .get(i)
                        .cloned()
                        .ok_or_else(|| anyhow!("{cmd}: -{c} needs a value"))?
                } else {
                    rest
                };
                p.flags.insert(c, Some(v));
                break;
            } else {
                bail!("{cmd}: unknown flag -{c}");
            }
        }
        i += 1;
    }
    p.args = words[i.min(words.len())..].to_vec();
    Ok(p)
}

/// Commands separated by a `;` word (`tmux a \; b`).
fn split_commands(words: &[String]) -> Vec<&[String]> {
    words
        .split(|w| w == ";")
        .filter(|c| !c.is_empty())
        .collect()
}

// ---- what the shim reaches outside itself -------------------------------------

/// Everything the commands reach beyond their arguments: the ranma they talk
/// to, the caller's pane and environment, and the log. A trait so the
/// commands are tested against a ranma that answers from a table, with no
/// socket, no environment and no file.
trait Host {
    /// One request to the ranma the caller runs in; its answer's body.
    fn send(&mut self, request: &str) -> Result<String>;
    /// The pane the call came from.
    fn caller(&self) -> Result<PaneId>;
    /// The environment a pane the call opens is given.
    fn env(&self) -> Vec<(String, String)>;
    /// Record a call that was not answered in full.
    fn log(&mut self, cmd: &[String], outcome: &str, detail: &[String]);
}

/// The real one: `RANMA_SOCKET`, the process environment, the cache dir.
struct Live;

impl Host for Live {
    fn send(&mut self, request: &str) -> Result<String> {
        ipc::send(request)
    }
    fn caller(&self) -> Result<PaneId> {
        caller_pane()
    }
    fn env(&self) -> Vec<(String, String)> {
        caller_env()
    }
    fn log(&mut self, cmd: &[String], outcome: &str, detail: &[String]) {
        log(cmd, outcome, detail)
    }
}

// ---- the state the shim sees ---------------------------------------------------

/// The caller's session, as tmux would show it.
struct View {
    session: String,
    caller: PaneId,
    /// The caller's session's panes, by id.
    panes: Vec<PaneInfo>,
}

impl View {
    fn load(host: &mut dyn Host) -> Result<View> {
        let caller = host.caller()?;
        let body = host.send("panes\n")?;
        let all: Vec<PaneInfo> = serde_json::from_str(body.trim()).context("reading the panes")?;
        let session = all
            .iter()
            .find(|p| p.id == caller)
            .map(|p| p.session.clone())
            .ok_or_else(|| anyhow!("can't find pane: %{caller}"))?;
        let panes = all.into_iter().filter(|p| p.session == session).collect();
        Ok(View {
            session,
            caller,
            panes,
        })
    }

    fn pane(&self, id: PaneId) -> Result<&PaneInfo> {
        self.panes
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| anyhow!("can't find pane: %{id}"))
    }

    fn window(&self, ws: u8) -> Vec<&PaneInfo> {
        self.panes.iter().filter(|p| p.workspace == ws).collect()
    }

    fn windows(&self) -> Vec<u8> {
        let mut w: Vec<u8> = self.panes.iter().map(|p| p.workspace).collect();
        w.sort_unstable();
        w.dedup();
        w
    }

    /// A pane target: `%N`, or a window (`@N`, `:N`, `session:N`) meaning its
    /// active pane, `session:N.M` / `:N.M` / `.M` meaning its pane M, or
    /// nothing meaning the caller.
    fn resolve_pane(&self, target: Option<&str>) -> Result<PaneId> {
        let Some(t) = target.filter(|t| !t.is_empty()) else {
            return Ok(self.caller);
        };
        if let Some(n) = t.strip_prefix('%') {
            let id: PaneId = n.parse().map_err(|_| anyhow!("can't find pane: {t}"))?;
            return self.pane(id).map(|p| p.id);
        }
        let (win, index) = match t.rsplit_once('.') {
            Some((w, i)) if i.chars().all(|c| c.is_ascii_digit()) && !i.is_empty() => {
                (w, Some(i.parse::<usize>().unwrap_or(usize::MAX)))
            }
            _ => (t, None),
        };
        let ws = if win.is_empty() {
            self.pane(self.caller)?.workspace
        } else {
            self.resolve_window(Some(win))?
        };
        let panes = self.window(ws);
        match index {
            Some(i) => panes.get(i).map(|p| p.id),
            None => panes
                .iter()
                .find(|p| p.focused)
                .or(panes.first())
                .map(|p| p.id),
        }
        .ok_or_else(|| anyhow!("can't find pane: {t}"))
    }

    /// A window target: `@N`, `:N`, `N`, `session:N`, a pane (`%N`, its
    /// window), the session's name (its current window), or nothing (the
    /// caller's window).
    fn resolve_window(&self, target: Option<&str>) -> Result<u8> {
        let caller_ws = self.pane(self.caller)?.workspace;
        let Some(t) = target.filter(|t| !t.is_empty()) else {
            return Ok(caller_ws);
        };
        if t.starts_with('%') {
            return Ok(self.pane(self.resolve_pane(Some(t))?)?.workspace);
        }
        let t = t.trim_start_matches('=');
        let w = match t.split_once(':') {
            Some((s, w)) => {
                if !s.is_empty() && s != self.session {
                    bail!("can't find session: {s}");
                }
                w
            }
            None if t == self.session => return Ok(caller_ws),
            None => t,
        };
        if w.is_empty() {
            return Ok(caller_ws);
        }
        let n = w.strip_prefix('@').unwrap_or(w);
        let n: u8 = n.parse().map_err(|_| anyhow!("can't find window: {t}"))?;
        if !self.windows().contains(&n) {
            bail!("can't find window: {t}");
        }
        Ok(n)
    }
}

/// The environment of whoever called the shim, for the panes it opens: tmux
/// gives a new pane its server's environment, and the shim's "server" is the
/// command it was started for (`ranma tmux-shim -- ai max2`), so a teammate
/// runs with that command's profile (`CLAUDE_CONFIG_DIR`), `PATH` and `TMUX`,
/// not with whatever the ranma server was started with. Left out: what ranma
/// sets for each pane itself, and what describes one shell, not a world.
fn caller_env() -> Vec<(String, String)> {
    pane_env(std::env::vars_os())
}

fn pane_env(
    vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(String, String)> {
    const PER_PANE: [&str; 11] = [
        "TERM",
        "COLORTERM",
        "RANMA",
        "RANMA_PANE",
        "RANMA_SOCKET",
        "TMUX_PANE",
        "PWD",
        "OLDPWD",
        "SHLVL",
        "_",
        "COLUMNS",
    ];
    vars.filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .filter(|(k, _)| !PER_PANE.contains(&k.as_str()) && k != "LINES")
        .collect()
}

fn caller_pane() -> Result<PaneId> {
    pane_from(|k| std::env::var(k).ok())
}

/// `TMUX_PANE` (`%N`) first, as a program that drives tmux may have set it
/// for a pane it opened, then ranma's own `RANMA_PANE`.
fn pane_from(var: impl Fn(&str) -> Option<String>) -> Result<PaneId> {
    let from_tmux = var("TMUX_PANE").and_then(|p| p.strip_prefix('%').and_then(|n| n.parse().ok()));
    from_tmux
        .or_else(|| var("RANMA_PANE").and_then(|p| p.parse().ok()))
        .context("no pane: neither TMUX_PANE nor RANMA_PANE is set")
}

// ---- formats ----------------------------------------------------------------------

/// `#{name}`, `#{?cond,then,else}`, `#{==:a,b}`, `#{!=:a,b}`, `##`, and the
/// one-letter aliases. A variable the shim does not know expands to nothing,
/// as in tmux, and is reported so the call is logged.
fn expand(fmt: &str, var: &dyn Fn(&str) -> Option<String>, unknown: &mut Vec<String>) -> String {
    let mut out = String::new();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '#' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('#') => out.push('#'),
            Some('{') => {
                let mut depth = 1;
                let mut inner = String::new();
                for c in chars.by_ref() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    inner.push(c);
                }
                out.push_str(&expand_inner(&inner, var, unknown));
            }
            Some(a) => {
                let name = match a {
                    'D' => "pane_id",
                    'P' => "pane_index",
                    'T' => "pane_title",
                    'S' => "session_name",
                    'I' => "window_index",
                    'W' => "window_name",
                    'F' => "window_flags",
                    'H' => "host",
                    'h' => "host_short",
                    other => {
                        out.push('#');
                        out.push(other);
                        continue;
                    }
                };
                out.push_str(&lookup(name, var, unknown));
            }
            None => out.push('#'),
        }
    }
    out
}

fn lookup(name: &str, var: &dyn Fn(&str) -> Option<String>, unknown: &mut Vec<String>) -> String {
    var(name).unwrap_or_else(|| {
        unknown.push(name.to_string());
        String::new()
    })
}

/// Split at top-level commas: `a,#{b,c},d` is three parts.
fn top_level_commas(s: &str) -> Vec<String> {
    let (mut parts, mut cur, mut depth) = (Vec::new(), String::new(), 0);
    for c in s.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    parts.push(cur);
    parts
}

fn expand_inner(
    inner: &str,
    var: &dyn Fn(&str) -> Option<String>,
    unknown: &mut Vec<String>,
) -> String {
    let truthy = |v: &str| !v.is_empty() && v != "0";
    if let Some(rest) = inner.strip_prefix('?') {
        let parts = top_level_commas(rest);
        let cond = parts.first().map(String::as_str).unwrap_or("");
        let value = if cond.contains("#{") {
            expand(cond, var, unknown)
        } else {
            lookup(cond, var, unknown)
        };
        let pick = if truthy(&value) { 1 } else { 2 };
        return expand(
            parts.get(pick).map(String::as_str).unwrap_or(""),
            var,
            unknown,
        );
    }
    for (op, eq) in [("==:", true), ("!=:", false)] {
        if let Some(rest) = inner.strip_prefix(op) {
            let parts = top_level_commas(rest);
            let a = expand(
                parts.first().map(String::as_str).unwrap_or(""),
                var,
                unknown,
            );
            let b = expand(parts.get(1).map(String::as_str).unwrap_or(""), var, unknown);
            return if (a == b) == eq { "1" } else { "0" }.into();
        }
    }
    lookup(inner, var, unknown)
}

/// The variables of one pane (and its window and session) in `view`.
fn pane_vars(view: &View, p: &PaneInfo) -> impl Fn(&str) -> Option<String> {
    let window = view.window(p.workspace);
    let index = window.iter().position(|q| q.id == p.id).unwrap_or(0);
    let window_panes = window.len();
    let windows = view.windows().len();
    let window_name = p
        .workspace_name
        .clone()
        .or_else(|| {
            window
                .iter()
                .find(|q| q.focused)
                .and_then(|q| q.program.clone())
        })
        .unwrap_or_else(|| "ranma".into());
    let host = crate::pane::hostname().to_string();
    let socket = std::env::var(ipc::ENV).unwrap_or_default();
    let (session, p) = (view.session.clone(), p.clone());
    move |name: &str| -> Option<String> {
        let b = |v: bool| if v { "1" } else { "0" }.to_string();
        Some(match name {
            "session_name" => session.clone(),
            "session_id" => "$0".into(),
            "session_windows" => windows.to_string(),
            "session_attached" => "1".into(),
            "window_id" => format!("@{}", p.workspace),
            "window_index" => p.workspace.to_string(),
            "window_name" => window_name.clone(),
            "window_active" => b(p.workspace_shown),
            "window_panes" => window_panes.to_string(),
            "window_flags" => if p.workspace_shown { "*" } else { "" }.into(),
            "pane_id" => format!("%{}", p.id),
            "pane_index" => index.to_string(),
            "pane_title" => p.title.clone(),
            "pane_current_path" => p
                .cwd
                .as_ref()
                .map(|c| c.display().to_string())
                .unwrap_or_default(),
            "pane_current_command" => p.program.clone().unwrap_or_default(),
            "pane_pid" => p.pid.to_string(),
            "pane_active" => b(p.focused),
            "pane_width" => p.cols.to_string(),
            "pane_height" => p.rows.to_string(),
            "pane_dead" | "pane_in_mode" | "pane_marked" | "pane_synchronized" => "0".into(),
            // Claude Code asks on every start; a shim client is never in control mode.
            "client_control_mode" => "0".into(),
            "window_width" | "client_width" => p.cols.to_string(),
            "window_height" | "client_height" => p.rows.to_string(),
            "host" => host.clone(),
            "host_short" => host.split('.').next().unwrap_or("").to_string(),
            "pid" => std::env::var("RANMA").unwrap_or_default(),
            "version" => VERSION.into(),
            "socket_path" => socket.clone(),
            _ => return None,
        })
    }
}

fn format_pane(view: &View, p: &PaneInfo, fmt: &str, unknown: &mut Vec<String>) -> String {
    let vars = pane_vars(view, p);
    expand(fmt, &vars, unknown)
}

// ---- commands ---------------------------------------------------------------------

/// How a call went, for the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Ok,
    /// Accepted, and does nothing here (layout, options).
    Ignored,
    /// Done, with something not honoured (a flag, a format variable).
    Partial,
}

fn run_inner(args: &[String], host: &mut dyn Host) -> Result<String> {
    let (global, rest) = split_global(args);
    if global.version && rest.is_empty() {
        return Ok(format!("tmux {VERSION}\n"));
    }
    if rest.is_empty() {
        let e = anyhow!("the ranma tmux shim does not start sessions (tmux with no command)");
        host.log(args, "refused", &[e.to_string()]);
        return Err(e);
    }
    let mut out = String::new();
    for cmd in split_commands(rest) {
        let (name, words) = cmd.split_first().expect("not empty");
        let mut notes = Vec::new();
        match command(name, words, &mut notes, &mut out, host) {
            Ok(Outcome::Ok) if notes.is_empty() => {}
            Ok(o) => {
                let what = match o {
                    Outcome::Ignored => "ignored",
                    _ => "partial",
                };
                host.log(cmd, what, &notes);
            }
            Err(e) => {
                let msg = e.to_string();
                let e = if msg.starts_with("unknown command") || msg.starts_with(name.as_str()) {
                    e
                } else {
                    e.context(name.clone())
                };
                host.log(cmd, "error", &[format!("{e:#}")]);
                return Err(e);
            }
        }
    }
    Ok(out)
}

fn command(
    name: &str,
    words: &[String],
    notes: &mut Vec<String>,
    out: &mut String,
    host: &mut dyn Host,
) -> Result<Outcome> {
    let unknown_vars = |notes: &mut Vec<String>, u: Vec<String>| {
        for v in u {
            let n = format!("unknown format variable {v}");
            if !notes.contains(&n) {
                notes.push(n);
            }
        }
    };
    match name {
        "split-window" | "splitw" => {
            let p = parse_flags(name, words, "bdhvPfIZ", "tcFlpe")?;
            for (f, what) in [
                ('f', "full size"),
                ('I', "stdin"),
                ('Z', "zoom"),
                ('e', "environment"),
            ] {
                if p.has(f) {
                    bail!("-{f} ({what}) is not supported by the ranma tmux shim");
                }
            }
            if p.has('l') || p.has('p') {
                notes.push("size (-l/-p) left to ranma's layout".into());
            }
            let view = View::load(host)?;
            let target = view.resolve_pane(p.value('t'))?;
            let side = match (p.has('h'), p.has('b')) {
                (true, false) => crate::action::Dir::Right,
                (true, true) => crate::action::Dir::Left,
                (false, false) => crate::action::Dir::Down,
                (false, true) => crate::action::Dir::Up,
            };
            let id: PaneId = host
                .send(&ipc::open_request(&OpenSpec {
                    beside: Some((target, side)),
                    background: p.has('d'),
                    cwd: p.value('c').map(PathBuf::from),
                    command: ipc::command_line(&p.args),
                    env: host.env(),
                    ..Default::default()
                }))?
                .trim()
                .parse()
                .context("reading the new pane's id")?;
            if p.has('P') {
                let view = View::load(host)?;
                let fmt = p
                    .value('F')
                    .unwrap_or("#{session_name}:#{window_index}.#{pane_index}");
                let mut u = Vec::new();
                out.push_str(&format_pane(&view, view.pane(id)?, fmt, &mut u));
                out.push('\n');
                unknown_vars(notes, u);
            }
            Ok(Outcome::Ok)
        }
        "respawn-pane" | "respawnp" => {
            let p = parse_flags(name, words, "k", "tce")?;
            if p.has('e') {
                bail!("-e (environment) is not supported by the ranma tmux shim");
            }
            if !p.has('k') {
                bail!(
                    "respawn-pane needs -k: ranma cannot tell whether the pane's program still runs"
                );
            }
            let view = View::load(host)?;
            let pane = view.resolve_pane(p.value('t'))?;
            host.send(&ipc::pane_request(
                pane,
                &PaneOp::Respawn {
                    env: host.env(),
                    command: ipc::command_line(&p.args),
                    cwd: p.value('c').map(PathBuf::from),
                },
            ))?;
            Ok(Outcome::Ok)
        }
        "send-keys" | "send" => {
            let p = parse_flags(name, words, "l", "t")?;
            let view = View::load(host)?;
            let pane = view.resolve_pane(p.value('t'))?;
            for w in &p.args {
                let input = match (p.has('l'), tmux_key(w)) {
                    (false, Some(chord)) => SendInput::Keys(vec![chord]),
                    _ => SendInput::Text(w.clone()),
                };
                host.send(&ipc::send_request(pane, &input))?;
            }
            Ok(Outcome::Ok)
        }
        "capture-pane" | "capturep" => {
            let p = parse_flags(name, words, "pJ", "tSE")?;
            if !p.has('p') {
                bail!("capture-pane without -p: the ranma tmux shim keeps no paste buffers");
            }
            if p.has('J') {
                notes.push("-J: wrapped lines are not joined".into());
            }
            if p.value('E').is_some_and(|e| e != "-") {
                notes.push("-E: the capture always ends at the bottom".into());
            }
            let history = match p.value('S') {
                None | Some("0") => 0,
                Some("-") => 1_000_000,
                Some(s) => match s.parse::<i64>() {
                    Ok(n) if n < 0 => n.unsigned_abs() as usize,
                    Ok(_) => {
                        notes.push("-S: a start below the top is taken as the top".into());
                        0
                    }
                    Err(_) => bail!("-S: `{s}` is not a line"),
                },
            };
            let view = View::load(host)?;
            let pane = view.resolve_pane(p.value('t'))?;
            out.push_str(&host.send(&format!("capture\n{pane}\n{history}\n"))?);
            Ok(if notes.is_empty() {
                Outcome::Ok
            } else {
                Outcome::Partial
            })
        }
        "display-message" | "display" => {
            let p = parse_flags(name, words, "p", "tF")?;
            let view = View::load(host)?;
            let pane = view.resolve_pane(p.value('t'))?;
            let fmt = p
                .value('F')
                .map(str::to_string)
                .unwrap_or_else(|| p.args.join(" "));
            let mut u = Vec::new();
            let text = format_pane(&view, view.pane(pane)?, &fmt, &mut u);
            unknown_vars(notes, u);
            if p.has('p') {
                out.push_str(&text);
                out.push('\n');
            } else if !text.is_empty() {
                // tmux shows it on the status line; ranma's toasts are that here.
                host.send(&ipc::toast_request(&text, false, None))?;
            }
            Ok(Outcome::Ok)
        }
        "list-panes" | "lsp" => {
            let p = parse_flags(name, words, "as", "tF")?;
            let view = View::load(host)?;
            let ids: Vec<&PaneInfo> = if p.has('a') || p.has('s') {
                view.panes.iter().collect()
            } else {
                view.window(view.resolve_window(p.value('t'))?)
            };
            let fmt = p.value('F').unwrap_or(
                "#{pane_index}: [#{pane_width}x#{pane_height}] #{pane_id}#{?pane_active, (active),}",
            );
            let mut u = Vec::new();
            for pane in ids {
                out.push_str(&format_pane(&view, pane, fmt, &mut u));
                out.push('\n');
            }
            unknown_vars(notes, u);
            Ok(Outcome::Ok)
        }
        "list-windows" | "lsw" => {
            let p = parse_flags(name, words, "a", "tF")?;
            let view = View::load(host)?;
            if let Some(t) = p.value('t')
                && t.trim_start_matches('=') != view.session
            {
                bail!("can't find session: {t}");
            }
            let fmt = p.value('F').unwrap_or(
                "#{window_index}: #{window_name}#{window_flags} (#{window_panes} panes)",
            );
            let mut u = Vec::new();
            for ws in view.windows() {
                let first = view.window(ws);
                let pane = first.iter().find(|p| p.focused).or(first.first());
                if let Some(pane) = pane {
                    out.push_str(&format_pane(&view, pane, fmt, &mut u));
                    out.push('\n');
                }
            }
            unknown_vars(notes, u);
            Ok(Outcome::Ok)
        }
        "list-sessions" | "ls" => {
            let p = parse_flags(name, words, "", "F")?;
            let view = View::load(host)?;
            let fmt = p
                .value('F')
                .unwrap_or("#{session_name}: #{session_windows} windows (attached)");
            let mut u = Vec::new();
            out.push_str(&format_pane(&view, view.pane(view.caller)?, fmt, &mut u));
            out.push('\n');
            unknown_vars(notes, u);
            Ok(Outcome::Ok)
        }
        "has-session" | "has" => {
            let p = parse_flags(name, words, "", "t")?;
            let view = View::load(host)?;
            match p.value('t').map(|t| t.trim_start_matches('=')) {
                None => Ok(Outcome::Ok),
                Some(t) if t.split(':').next() == Some(view.session.as_str()) => Ok(Outcome::Ok),
                Some(t) => bail!("can't find session: {t}"),
            }
        }
        "kill-pane" | "killp" => {
            let p = parse_flags(name, words, "", "t")?;
            let view = View::load(host)?;
            let pane = view.resolve_pane(p.value('t'))?;
            host.send(&ipc::pane_request(pane, &PaneOp::Close))?;
            Ok(Outcome::Ok)
        }
        "select-pane" | "selectp" => {
            let p = parse_flags(name, words, "", "tTP")?;
            let view = View::load(host)?;
            let pane = view.resolve_pane(p.value('t'))?;
            if p.has('P') {
                notes.push("-P (style) ignored".into());
            }
            match p.value('T') {
                // tmux's -T names the pane and leaves focus alone.
                Some(title) => {
                    host.send(&ipc::pane_request(pane, &PaneOp::Rename(title.into())))?;
                }
                None if !p.has('P') => {
                    host.send(&ipc::pane_request(pane, &PaneOp::Focus))?;
                }
                None => {}
            }
            Ok(if notes.is_empty() {
                Outcome::Ok
            } else {
                Outcome::Partial
            })
        }
        // ranma owns the layout, the styling and the options.
        "select-layout" | "selectl" | "resize-pane" | "resizep" | "set-option" | "set"
        | "set-window-option" | "setw" | "set-hook" | "refresh-client" | "refresh"
        | "start-server" | "start" | "show-options" | "show" => Ok(Outcome::Ignored),
        "new-session" | "new" | "attach-session" | "attach" | "a" | "kill-session"
        | "kill-server" | "switch-client" | "switchc" | "detach-client" | "detach" => {
            bail!("{name}: the ranma tmux shim does not start, attach or end sessions")
        }
        other => bail!("unknown command: {other}"),
    }
}

/// A tmux key name as a ranma chord: `Enter`, `C-c`, `M-x`, `Up`, `BSpace`,
/// `F1`... `None` for anything else, which `send-keys` types as text.
fn tmux_key(name: &str) -> Option<Chord> {
    let (mods, base) = {
        let mut mods = Vec::new();
        let mut rest = name;
        loop {
            match rest.get(..2) {
                Some("C-") if rest.len() > 2 => mods.push("ctrl"),
                Some("M-") if rest.len() > 2 => mods.push("alt"),
                Some("S-") if rest.len() > 2 => mods.push("shift"),
                _ => break,
            }
            rest = &rest[2..];
        }
        (mods, rest)
    };
    let key = match base {
        "Enter" => "return",
        "Escape" => "escape",
        "Tab" => "tab",
        "BSpace" => "backspace",
        "Space" => "space",
        "Up" => "up",
        "Down" => "down",
        "Left" => "left",
        "Right" => "right",
        "Home" => "home",
        "End" => "end",
        "DC" => "delete",
        "PPage" | "PageUp" => "pageup",
        "NPage" | "PageDown" => "pagedown",
        f if f.len() >= 2 && f.starts_with('F') && f[1..].chars().all(|c| c.is_ascii_digit()) => {
            return format!(
                "{}{}",
                mods.iter().map(|m| format!("{m}+")).collect::<String>(),
                f.to_lowercase()
            )
            .parse()
            .ok();
        }
        // A single character with a modifier (`C-c`, `M-x`) is a key; alone,
        // it is text.
        c if c.chars().count() == 1 && !mods.is_empty() => c,
        _ => return None,
    };
    let spelled: String = mods.iter().map(|m| format!("{m}+")).collect::<String>() + key;
    spelled.parse().ok()
}

/// One line per call not answered in full: when, the command and its flags,
/// what happened. Never its text: arguments that are not flags are counted.
fn log(cmd: &[String], outcome: &str, detail: &[String]) {
    let Some(dir) = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .map(|d| d.join("ranma"))
    else {
        return;
    };
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    append_log(&dir, &log_line(cmd, outcome, detail, secs));
}

/// The log's line for one call: its words that are flags, a count of the
/// rest, so a pane's text never reaches the log.
fn log_line(cmd: &[String], outcome: &str, detail: &[String], secs: u64) -> String {
    let mut words = Vec::new();
    let mut hidden = 0;
    for (i, w) in cmd.iter().enumerate() {
        if i == 0 || (w.starts_with('-') && w.len() <= 4) {
            words.push(w.clone());
        } else {
            hidden += 1;
        }
    }
    if hidden > 0 {
        words.push(format!("<{hidden} not logged>"));
    }
    serde_json::json!({
        "time": secs,
        "argv": words,
        "outcome": outcome,
        "detail": detail,
    })
    .to_string()
}

/// Append a line to `dir/tmux-shim.log`, private to the user, moving a log
/// past 1 MiB aside to `.1` first so it never grows without end.
fn append_log(dir: &Path, line: &str) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("tmux-shim.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::rename(&path, dir.join("tmux-shim.log.1"));
    }
    use std::os::unix::fs::OpenOptionsExt;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
    {
        let _ = writeln!(f, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    fn info(id: PaneId, ws: u8, focused: bool) -> PaneInfo {
        PaneInfo {
            id,
            session: "main".into(),
            workspace: ws,
            focused,
            visible: ws == 1,
            floating: false,
            title: format!("t{id}"),
            program: Some("zsh".into()),
            cwd: Some("/tmp".into()),
            pid: 100 + id as u32,
            cols: 80,
            rows: 24,
            workspace_name: None,
            workspace_shown: ws == 1,
        }
    }

    fn view() -> View {
        View {
            session: "main".into(),
            caller: 1,
            panes: vec![info(1, 1, true), info(4, 1, false), info(7, 3, true)],
        }
    }

    #[test]
    fn global_flags_come_off_the_front() {
        let a = w(&[
            "-S",
            "/run/x.sock",
            "-2",
            "display-message",
            "-p",
            "#{pane_id}",
        ]);
        let (g, rest) = split_global(&a);
        assert_eq!(g.socket_path.as_deref(), Some("/run/x.sock"));
        assert_eq!(rest, &a[3..]);
        let v = w(&["-V"]);
        let (g, rest) = split_global(&v);
        assert!(g.version && rest.is_empty());
        assert_eq!(
            split_global(&w(&["-L", "swarm", "ls"]))
                .0
                .socket_name
                .as_deref(),
            Some("swarm")
        );
    }

    #[test]
    fn flags_parse_the_tmux_way() {
        // What Claude Code sends for its first teammate.
        let p = parse_flags(
            "split-window",
            &w(&[
                "-d",
                "-t",
                "%1",
                "-h",
                "-l",
                "70%",
                "-P",
                "-F",
                "#{pane_id}",
                "--",
                "cat",
            ]),
            "bdhvPfIZ",
            "tcFlpe",
        )
        .unwrap();
        assert!(p.has('d') && p.has('h') && p.has('P'));
        assert_eq!(p.value('t'), Some("%1"));
        assert_eq!(p.value('F'), Some("#{pane_id}"));
        assert_eq!(p.args, w(&["cat"]));
        // Grouped letters, a value stuck to its flag, and an unknown flag.
        let p = parse_flags("x", &w(&["-dP", "-t%4", "echo", "-n"]), "dP", "t").unwrap();
        assert!(p.has('d') && p.has('P'));
        assert_eq!(p.value('t'), Some("%4"));
        assert_eq!(p.args, w(&["echo", "-n"]));
        let e = parse_flags("kill-pane", &w(&["-a"]), "", "t").unwrap_err();
        assert!(e.to_string().contains("unknown flag -a"), "{e}");
        assert!(parse_flags("x", &w(&["-t"]), "", "t").is_err());
    }

    #[test]
    fn commands_split_on_semicolons() {
        let a = w(&["select-pane", "-t", "%1", ";", "kill-pane", "-t", "%2"]);
        assert_eq!(split_commands(&a).len(), 2);
    }

    #[test]
    fn targets_resolve_inside_the_callers_session() {
        let v = view();
        assert_eq!(v.resolve_pane(None).unwrap(), 1);
        assert_eq!(v.resolve_pane(Some("%4")).unwrap(), 4);
        assert_eq!(v.resolve_pane(Some("@3")).unwrap(), 7);
        assert_eq!(v.resolve_pane(Some("main:1.1")).unwrap(), 4);
        assert_eq!(v.resolve_pane(Some(":1")).unwrap(), 1);
        assert_eq!(v.resolve_pane(Some(".1")).unwrap(), 4);
        assert_eq!(v.resolve_window(Some("%7")).unwrap(), 3);
        assert_eq!(v.resolve_window(Some("main")).unwrap(), 1);
        for bad in ["%99", "@2", "other:1", "main:1.5", "nonsense"] {
            assert!(v.resolve_pane(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn formats_expand_like_tmux() {
        let v = view();
        let p = v.pane(4).unwrap().clone();
        let mut u = Vec::new();
        let f = |fmt: &str, u: &mut Vec<String>| format_pane(&v, &p, fmt, u);
        assert_eq!(f("#{pane_id}", &mut u), "%4");
        assert_eq!(f("#{window_id} #D #S:#I.#P", &mut u), "@1 %4 main:1.1");
        assert_eq!(f("#{?pane_active,yes,no}", &mut u), "no");
        assert_eq!(f("#{?window_active,#{pane_id},x}", &mut u), "%4");
        assert_eq!(f("#{==:#{pane_index},1}#{!=:a,a}", &mut u), "10");
        assert_eq!(f("## #{window_panes}", &mut u), "# 2");
        assert_eq!(f("#{client_control_mode}", &mut u), "0");
        assert!(u.is_empty(), "{u:?}");
        assert_eq!(f("[#{pane_nonsense}]", &mut u), "[]");
        assert_eq!(u, vec!["pane_nonsense".to_string()]);
    }

    #[test]
    fn tmux_key_names_become_chords() {
        let k = |s: &str| tmux_key(s).map(|c| c.to_string());
        assert_eq!(k("Enter"), Some("return".into()));
        assert_eq!(k("C-c"), Some("ctrl+c".into()));
        assert_eq!(k("M-x"), Some("alt+x".into()));
        assert_eq!(k("C-M-Left"), Some("ctrl+alt+left".into()));
        assert_eq!(k("BSpace"), Some("backspace".into()));
        assert_eq!(k("F5"), Some("f5".into()));
        // Words and single letters are text.
        assert_eq!(k("hello"), None);
        assert_eq!(k("q"), None);
        assert_eq!(k("C-"), None);
    }

    // ---- the commands, against a ranma that answers from a table ----------------

    /// A ranma with the panes of `view()` (plus one in another session), that
    /// records every request and every log line.
    struct Fake {
        caller: Option<PaneId>,
        panes: Vec<PaneInfo>,
        sent: Vec<String>,
        logged: Vec<(Vec<String>, String, Vec<String>)>,
        /// The id an `open` answers with; the pane is added to `panes`.
        next_id: PaneId,
        /// Answered to `capture`.
        screen: String,
        /// Every request fails with this, when set.
        down: Option<String>,
    }

    fn fake() -> Fake {
        let mut panes = view().panes;
        let mut other = info(9, 1, true);
        other.session = "other".into();
        panes.push(other);
        Fake {
            caller: Some(1),
            panes,
            sent: Vec::new(),
            logged: Vec::new(),
            next_id: 12,
            screen: "$ ls\nfile\n".into(),
            down: None,
        }
    }

    impl Host for Fake {
        fn send(&mut self, request: &str) -> Result<String> {
            if let Some(e) = &self.down {
                bail!("{e}");
            }
            self.sent.push(request.to_string());
            Ok(match request.lines().next().unwrap_or("") {
                "panes" => serde_json::to_string(&self.panes).unwrap(),
                "open" => {
                    let id = self.next_id;
                    self.panes.push(info(id, 1, false));
                    format!("{id}\n")
                }
                "capture" => self.screen.clone(),
                _ => String::new(),
            })
        }
        fn caller(&self) -> Result<PaneId> {
            self.caller.context("no pane")
        }
        fn env(&self) -> Vec<(String, String)> {
            vec![("CLAUDE_CONFIG_DIR".into(), "/p".into())]
        }
        fn log(&mut self, cmd: &[String], outcome: &str, detail: &[String]) {
            self.logged
                .push((cmd.to_vec(), outcome.to_string(), detail.to_vec()));
        }
    }

    impl Fake {
        /// The requests after the `panes` reads.
        fn actions(&self) -> Vec<&str> {
            self.sent
                .iter()
                .map(String::as_str)
                .filter(|r| *r != "panes\n")
                .collect()
        }
    }

    fn call(f: &mut Fake, args: &[&str]) -> Result<String> {
        run_inner(&w(args), f)
    }

    #[test]
    fn version_answers_without_ranma_and_a_bare_call_is_refused() {
        let mut f = fake();
        f.down = Some("no ranma".into());
        assert_eq!(call(&mut f, &["-V"]).unwrap(), format!("tmux {VERSION}\n"));
        let e = call(&mut f, &["-2"]).unwrap_err();
        assert!(format!("{e:#}").contains("does not start sessions"), "{e}");
        assert_eq!(f.logged.len(), 1);
        assert_eq!(f.logged[0].1, "refused");
    }

    #[test]
    fn split_window_opens_beside_its_target_with_the_callers_environment() {
        // What Claude Code sends for a teammate, and the id it reads back.
        let mut f = fake();
        let out = call(
            &mut f,
            &[
                "split-window",
                "-d",
                "-t",
                "%4",
                "-h",
                "-c",
                "/w",
                "-P",
                "-F",
                "#{pane_id}",
                "--",
                "claude",
                "--team",
            ],
        )
        .unwrap();
        assert_eq!(out, "%12\n");
        let expect = ipc::open_request(&OpenSpec {
            beside: Some((4, crate::action::Dir::Right)),
            background: true,
            cwd: Some("/w".into()),
            command: Some("'claude' '--team'".into()),
            env: vec![("CLAUDE_CONFIG_DIR".into(), "/p".into())],
            ..Default::default()
        });
        assert_eq!(f.actions(), vec![expect.as_str()]);
        // A size is left to the layout, which is logged as partial.
        assert!(f.logged.is_empty(), "{:?}", f.logged);
    }

    #[test]
    fn split_window_sides_follow_h_and_b() {
        for (flags, side) in [
            (&["-h"][..], "right"),
            (&["-h", "-b"][..], "left"),
            (&[][..], "down"),
            (&["-b"][..], "up"),
        ] {
            let mut f = fake();
            let mut args = vec!["splitw"];
            args.extend_from_slice(flags);
            assert_eq!(call(&mut f, &args).unwrap(), "", "{flags:?}");
            assert!(
                f.actions()[0].contains(&format!("beside=1 {side}\n")),
                "{flags:?}: {}",
                f.actions()[0]
            );
            assert!(!f.actions()[0].contains("background="), "{flags:?}");
        }
    }

    #[test]
    fn split_window_default_print_format_and_what_it_refuses() {
        let mut f = fake();
        assert_eq!(call(&mut f, &["split-window", "-P"]).unwrap(), "main:1.2\n");
        let mut f = fake();
        call(&mut f, &["split-window", "-l", "30%"]).unwrap();
        assert_eq!(f.logged.len(), 1);
        assert_eq!(f.logged[0].1, "partial");
        assert!(f.logged[0].2[0].contains("size"), "{:?}", f.logged);
        for flag in ["-f", "-I", "-Z", "-eX=1"] {
            let mut f = fake();
            let e = call(&mut f, &["split-window", flag]).unwrap_err();
            assert!(format!("{e:#}").contains("not supported"), "{flag}: {e}");
            assert!(f.sent.is_empty(), "{flag}: nothing is sent");
            assert_eq!(f.logged[0].1, "error");
        }
        // An answer that is not an id is an error, not a pane %0.
        let mut f = fake();
        f.next_id = 12;
        struct Garbled(Fake);
        impl Host for Garbled {
            fn send(&mut self, r: &str) -> Result<String> {
                let a = self.0.send(r)?;
                Ok(if r.starts_with("open") {
                    "what\n".into()
                } else {
                    a
                })
            }
            fn caller(&self) -> Result<PaneId> {
                self.0.caller()
            }
            fn env(&self) -> Vec<(String, String)> {
                Vec::new()
            }
            fn log(&mut self, c: &[String], o: &str, d: &[String]) {
                self.0.log(c, o, d)
            }
        }
        let e = run_inner(&w(&["split-window"]), &mut Garbled(f)).unwrap_err();
        assert!(format!("{e:#}").contains("new pane's id"), "{e:#}");
    }

    #[test]
    fn respawn_pane_needs_k_and_replaces_the_process() {
        let mut f = fake();
        let e = call(&mut f, &["respawn-pane", "-t", "%4"]).unwrap_err();
        assert!(format!("{e:#}").contains("needs -k"), "{e}");
        let e = call(&mut f, &["respawnp", "-k", "-e", "A=1"]).unwrap_err();
        assert!(format!("{e:#}").contains("-e"), "{e}");
        assert!(f.actions().is_empty());
        call(&mut f, &["respawnp", "-k", "-t", "%4", "-c", "/w", "top"]).unwrap();
        let expect = ipc::pane_request(
            4,
            &PaneOp::Respawn {
                env: vec![("CLAUDE_CONFIG_DIR".into(), "/p".into())],
                command: Some("top".into()),
                cwd: Some("/w".into()),
            },
        );
        assert_eq!(f.actions(), vec![expect.as_str()]);
    }

    #[test]
    fn send_keys_sends_key_names_as_keys_and_the_rest_as_text() {
        let mut f = fake();
        call(
            &mut f,
            &["send-keys", "-t", "%4", "echo hi", "Enter", "C-c"],
        )
        .unwrap();
        let key = |k: &str| SendInput::Keys(vec![k.parse().unwrap()]);
        assert_eq!(
            f.actions(),
            vec![
                ipc::send_request(4, &SendInput::Text("echo hi".into())).as_str(),
                ipc::send_request(4, &key("return")).as_str(),
                ipc::send_request(4, &key("ctrl+c")).as_str(),
            ]
        );
        // -l: every word literally, key names too.
        let mut f = fake();
        call(&mut f, &["send", "-l", "Enter"]).unwrap();
        assert_eq!(
            f.actions(),
            vec![ipc::send_request(1, &SendInput::Text("Enter".into())).as_str()]
        );
    }

    #[test]
    fn capture_pane_prints_the_screen_and_reads_its_start_line() {
        let mut f = fake();
        assert_eq!(
            call(&mut f, &["capture-pane", "-p", "-t", "%4"]).unwrap(),
            "$ ls\nfile\n"
        );
        assert_eq!(f.actions(), vec!["capture\n4\n0\n"]);
        assert!(f.logged.is_empty());
        for (start, history) in [("-", 1_000_000), ("-200", 200), ("0", 0)] {
            let mut f = fake();
            call(&mut f, &["capturep", "-p", "-S", start]).unwrap();
            assert_eq!(
                f.actions(),
                vec![format!("capture\n1\n{history}\n").as_str()]
            );
        }
        // What it does not honour is done anyway, and logged as partial.
        let mut f = fake();
        call(&mut f, &["capturep", "-pJ", "-S", "5", "-E", "10"]).unwrap();
        assert_eq!(f.actions(), vec!["capture\n1\n0\n"]);
        assert_eq!(f.logged.len(), 1);
        assert_eq!(f.logged[0].1, "partial");
        assert_eq!(f.logged[0].2.len(), 3, "{:?}", f.logged[0].2);
        // No buffers, and a start that is not a line.
        let mut f = fake();
        assert!(
            call(&mut f, &["capture-pane"])
                .unwrap_err()
                .to_string()
                .contains("paste buffers")
        );
        let e = call(&mut f, &["capture-pane", "-p", "-S", "top"]).unwrap_err();
        assert!(format!("{e:#}").contains("not a line"), "{e}");
        assert!(f.actions().is_empty());
    }

    #[test]
    fn display_message_prints_with_p_and_toasts_without() {
        let mut f = fake();
        let out = call(
            &mut f,
            &["display-message", "-p", "-t", "%7", "#{window_index} #{x}"],
        )
        .unwrap();
        assert_eq!(out, "3 \n");
        assert_eq!(f.logged.len(), 1, "an unknown variable is logged");
        assert_eq!(f.logged[0].1, "partial");
        assert_eq!(f.logged[0].2, vec!["unknown format variable x".to_string()]);
        // -F wins over the arguments.
        let mut f = fake();
        assert_eq!(
            call(&mut f, &["display", "-p", "-F", "#D", "ignored"]).unwrap(),
            "%1\n"
        );
        let mut f = fake();
        assert_eq!(
            call(&mut f, &["display", "hello", "#{pane_id}"]).unwrap(),
            ""
        );
        assert_eq!(
            f.actions(),
            vec![ipc::toast_request("hello %1", false, None).as_str()]
        );
        // An empty message shows nothing.
        let mut f = fake();
        call(&mut f, &["display", ""]).unwrap();
        assert!(f.actions().is_empty());
    }

    #[test]
    fn list_panes_lists_a_window_or_the_whole_session() {
        let mut f = fake();
        assert_eq!(
            call(&mut f, &["list-panes"]).unwrap(),
            "0: [80x24] %1 (active)\n1: [80x24] %4\n"
        );
        assert_eq!(
            call(&mut f, &["lsp", "-t", "@3", "-F", "#D"]).unwrap(),
            "%7\n"
        );
        // -a and -s: the session, never another one (%9 is in `other`).
        assert_eq!(
            call(&mut f, &["lsp", "-a", "-F", "#D"]).unwrap(),
            "%1\n%4\n%7\n"
        );
        assert_eq!(
            call(&mut f, &["lsp", "-s", "-F", "#D"]).unwrap(),
            "%1\n%4\n%7\n"
        );
        assert!(call(&mut f, &["lsp", "-t", "@5"]).is_err());
    }

    #[test]
    fn list_windows_and_sessions_show_only_the_callers_session() {
        let mut f = fake();
        assert_eq!(
            call(&mut f, &["list-windows"]).unwrap(),
            "1: zsh* (2 panes)\n3: zsh (1 panes)\n"
        );
        assert_eq!(
            call(&mut f, &["lsw", "-t", "=main", "-F", "#{window_id}"]).unwrap(),
            "@1\n@3\n"
        );
        let e = call(&mut f, &["lsw", "-t", "other"]).unwrap_err();
        assert!(
            format!("{e:#}").contains("can't find session: other"),
            "{e}"
        );
        assert_eq!(
            call(&mut f, &["ls"]).unwrap(),
            "main: 2 windows (attached)\n"
        );
        assert_eq!(
            call(&mut f, &["list-sessions", "-F", "#S"]).unwrap(),
            "main\n"
        );
    }

    #[test]
    fn has_session_knows_only_the_callers() {
        let mut f = fake();
        assert_eq!(call(&mut f, &["has-session"]).unwrap(), "");
        assert_eq!(call(&mut f, &["has", "-t", "=main"]).unwrap(), "");
        assert_eq!(call(&mut f, &["has", "-t", "main:1"]).unwrap(), "");
        let e = call(&mut f, &["has", "-t", "other"]).unwrap_err();
        assert_eq!(format!("{e:#}"), "has: can't find session: other");
    }

    #[test]
    fn kill_and_select_pane_act_on_their_target() {
        let mut f = fake();
        call(&mut f, &["kill-pane", "-t", "%4"]).unwrap();
        call(&mut f, &["selectp", "-t", ":1.1"]).unwrap();
        call(&mut f, &["select-pane", "-t", "%7", "-T", "lead"]).unwrap();
        assert_eq!(
            f.actions(),
            vec![
                ipc::pane_request(4, &PaneOp::Close).as_str(),
                ipc::pane_request(4, &PaneOp::Focus).as_str(),
                // -T names it and leaves focus where it was.
                ipc::pane_request(7, &PaneOp::Rename("lead".into())).as_str(),
            ]
        );
        assert!(f.logged.is_empty());
        // -P alone (a style) changes nothing, and says so.
        let mut f = fake();
        call(&mut f, &["select-pane", "-P", "bg=red"]).unwrap();
        assert!(f.actions().is_empty());
        assert_eq!(f.logged[0].1, "partial");
        assert!(
            call(&mut fake(), &["kill-pane", "-t", "%9"]).is_err(),
            "another session's pane"
        );
    }

    #[test]
    fn layout_and_options_are_accepted_and_logged_as_ignored() {
        let mut f = fake();
        call(
            &mut f,
            &["select-layout", "tiled", ";", "set", "-g", "mouse", "on"],
        )
        .unwrap();
        assert!(f.sent.is_empty(), "ranma owns the layout");
        let outcomes: Vec<&str> = f.logged.iter().map(|l| l.1.as_str()).collect();
        assert_eq!(outcomes, vec!["ignored", "ignored"]);
    }

    #[test]
    fn session_commands_and_unknown_ones_fail_naming_themselves() {
        for cmd in ["new-session", "attach", "kill-server", "detach"] {
            let mut f = fake();
            let e = call(&mut f, &[cmd]).unwrap_err();
            assert!(format!("{e:#}").starts_with(cmd), "{e}");
            assert_eq!(f.logged[0].1, "error");
        }
        let e = call(&mut fake(), &["break-pane"]).unwrap_err();
        assert_eq!(format!("{e:#}"), "unknown command: break-pane");
        // An error from inside a command is given its name.
        let e = call(&mut fake(), &["kill-pane", "-t", "%99"]).unwrap_err();
        assert_eq!(format!("{e:#}"), "kill-pane: can't find pane: %99");
    }

    #[test]
    fn a_failing_command_stops_the_ones_after_it() {
        let mut f = fake();
        let r = call(
            &mut f,
            &["kill-pane", "-t", "%99", ";", "kill-pane", "-t", "%4"],
        );
        assert!(r.is_err());
        assert!(f.actions().is_empty(), "{:?}", f.actions());
        // Output of every command is joined, in order.
        let mut f = fake();
        let out = call(&mut f, &["display", "-p", "a", ";", "display", "-p", "b"]).unwrap();
        assert_eq!(out, "a\nb\n");
    }

    #[test]
    fn without_a_pane_or_a_ranma_nothing_is_done() {
        let mut f = fake();
        f.caller = None;
        assert!(call(&mut f, &["list-panes"]).is_err());
        let mut f = fake();
        f.caller = Some(42);
        let e = call(&mut f, &["list-panes"]).unwrap_err();
        assert!(format!("{e:#}").contains("can't find pane: %42"), "{e:#}");
        let mut f = fake();
        f.down = Some("connecting to ranma".into());
        let e = call(&mut f, &["kill-pane"]).unwrap_err();
        assert!(format!("{e:#}").contains("connecting to ranma"), "{e:#}");
    }

    // ---- routing, environment, the log ------------------------------------------

    #[test]
    fn a_call_is_ours_only_when_its_socket_names_this_ranma() {
        let ours = Some("/run/ranma/s");
        let tmux = "/run/ranma/s,123,0";
        assert!(is_for_us(&w(&["ls"]), ours, tmux));
        assert!(is_for_us(
            &w(&["-S", "/run/ranma/s", "ls"]),
            ours,
            "/tmp/tmux-1000/default,1,0"
        ));
        // A real tmux's server, by TMUX, -S or -L.
        assert!(!is_for_us(&w(&["ls"]), ours, "/tmp/tmux-1000/default,1,0"));
        assert!(!is_for_us(&w(&["-S", "/tmp/x", "ls"]), ours, tmux));
        assert!(!is_for_us(&w(&["-L", "work", "ls"]), ours, tmux));
        // Outside ranma, nothing is ours, an empty socket included.
        assert!(!is_for_us(&w(&["ls"]), None, tmux));
        assert!(!is_for_us(&w(&["ls"]), Some(""), ","));
    }

    #[test]
    fn the_caller_is_tmux_pane_first_then_ranma_pane() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            pane_from(env(&[("TMUX_PANE", "%5"), ("RANMA_PANE", "2")])).unwrap(),
            5
        );
        assert_eq!(pane_from(env(&[("RANMA_PANE", "2")])).unwrap(), 2);
        // A TMUX_PANE that is not `%N` falls through.
        assert_eq!(
            pane_from(env(&[("TMUX_PANE", "5"), ("RANMA_PANE", "2")])).unwrap(),
            2
        );
        assert!(pane_from(env(&[])).is_err());
    }

    #[test]
    fn a_new_pane_gets_the_callers_world_without_its_per_pane_variables() {
        use std::ffi::OsString;
        let vars = [
            ("CLAUDE_CONFIG_DIR", "/p"),
            ("PATH", "/shim:/usr/bin"),
            ("TMUX", "/s,1,0"),
            ("TMUX_PANE", "%1"),
            ("RANMA_PANE", "1"),
            ("PWD", "/x"),
            ("LINES", "24"),
            ("COLUMNS", "80"),
            ("TERM", "xterm"),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let got: Vec<String> = pane_env(vars.into_iter())
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(got, vec!["CLAUDE_CONFIG_DIR", "PATH", "TMUX"]);
    }

    #[test]
    fn the_log_keeps_flags_and_counts_the_text() {
        let line = log_line(
            &w(&[
                "send-keys",
                "-t",
                "%1",
                "rm -rf secret",
                "Enter",
                "--long-option",
            ]),
            "partial",
            &w(&["why"]),
            7,
        );
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["time"], 7);
        assert_eq!(v["outcome"], "partial");
        assert_eq!(v["detail"], serde_json::json!(["why"]));
        assert_eq!(
            v["argv"],
            serde_json::json!(["send-keys", "-t", "<4 not logged>"])
        );
        assert!(!line.contains("secret"));
        let bare = log_line(&w(&["ls"]), "error", &[], 0);
        assert!(!bare.contains("not logged"), "{bare}");
    }

    #[test]
    fn the_log_appends_privately_and_rotates_past_a_mebibyte() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ranma-tmux-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("tmux-shim.log");
        append_log(&dir, "one");
        append_log(&dir, "two");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::write(&path, vec![b'x'; (1 << 20) + 1]).unwrap();
        append_log(&dir, "three");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "three\n");
        assert_eq!(
            std::fs::metadata(dir.join("tmux-shim.log.1"))
                .unwrap()
                .len(),
            (1 << 20) + 1
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn more_targets_and_formats() {
        let v = view();
        // `=` pins an exact name, a session alone is its current window.
        assert_eq!(v.resolve_window(Some("=main:3")).unwrap(), 3);
        assert_eq!(v.resolve_window(Some("main:")).unwrap(), 1);
        assert_eq!(v.resolve_window(Some("3")).unwrap(), 3);
        assert_eq!(v.resolve_window(None).unwrap(), 1);
        assert_eq!(v.resolve_pane(Some("")).unwrap(), 1);
        assert_eq!(v.resolve_pane(Some("main:3")).unwrap(), 7);
        assert!(v.resolve_pane(Some("%x")).is_err());
        assert!(v.resolve_window(Some("main:x")).is_err());
        // A window with no focused pane means its first.
        let mut v = view();
        v.panes[2].focused = false;
        assert_eq!(v.resolve_pane(Some("@3")).unwrap(), 7);
        let p = v.pane(7).unwrap().clone();
        let mut u = Vec::new();
        let f = |fmt: &str, u: &mut Vec<String>| format_pane(&v, &p, fmt, u);
        assert_eq!(
            f("#{window_name}", &mut u),
            "ranma",
            "no name, no focused program"
        );
        assert_eq!(
            f(
                "#{pane_current_path}|#{pane_current_command}|#{pane_pid}|#T|#F|#{session_windows}",
                &mut u
            ),
            "/tmp|zsh|107|t7||2"
        );
        assert_eq!(
            f("#{window_width}x#{client_height} #{version}", &mut u),
            format!("80x24 {VERSION}")
        );
        assert_eq!(
            f("#{pane_dead}#{pane_in_mode}#{session_attached}", &mut u),
            "001"
        );
        // `#` before anything else is kept, and so is a trailing one.
        assert_eq!(f("#x #", &mut u), "#x #");
        assert_eq!(f("#{?#{==:#{pane_id},%7},me,you}", &mut u), "me");
        assert_eq!(f("#{?pane_active,a}", &mut u), "", "no else is nothing");
        assert!(u.is_empty(), "{u:?}");
        // A named workspace is the window's name.
        let mut p = p.clone();
        p.workspace_name = Some("agents".into());
        assert_eq!(format_pane(&v, &p, "#W", &mut u), "agents");
    }

    #[test]
    fn more_key_names() {
        let k = |s: &str| tmux_key(s).map(|c| c.to_string());
        assert_eq!(k("S-Tab"), Some("shift+tab".into()));
        assert_eq!(k("PPage"), Some("pageup".into()));
        assert_eq!(k("NPage"), Some("pagedown".into()));
        assert_eq!(k("DC"), Some("delete".into()));
        assert_eq!(k("C-F12"), Some("ctrl+f12".into()));
        for name in ["Escape", "Space", "Up", "Down", "Right", "Home", "End"] {
            assert!(k(name).is_some(), "{name}");
        }
        assert_eq!(k("Fx"), None);
    }
}
