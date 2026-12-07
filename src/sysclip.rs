//! Every copy is also set on this machine's clipboard directly, when the
//! terminal driving ranma is on this machine.
//!
//! A copy leaves as OSC 52 to the terminal, which owns the clipboard, and
//! nothing comes back to say whether it was taken. Several terminals ignore
//! it: the VTE family (GNOME Terminal, Ptyxis, Tilix, Terminator), an xterm
//! that was not told to allow it, an outer tmux without `set-clipboard`. In
//! those ranma said "copied" and the clipboard never changed, and the
//! terminal's own Ctrl+Shift+C could not help, since the selection is drawn by
//! ranma and the terminal has none. When the terminal is local, the clipboard
//! is this machine's, so ranma sets it with the platform's own tool as well:
//! `wl-copy` on Wayland, `xclip` (else `xsel`) on X11, `pbcopy` on macOS.
//!
//! WSL is [`crate::winclip`]'s; a terminal across ssh has its clipboard on
//! another machine, which OSC 52 alone reaches. No tool installed means the
//! terminal is the only way, which `ranma health` says rather than a toast at
//! every copy, since a terminal that takes OSC 52 needs no tool at all.

use std::io::{Read, Seek};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::pane::AppEvent;

/// Each tool forks a server and its parent returns at once; this is for one
/// that cannot reach its display.
const TIMEOUT: Duration = Duration::from_secs(5);

/// A program that writes this machine's clipboard from stdin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    WlCopy,
    Xclip,
    Xsel,
    Pbcopy,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::WlCopy => "wl-copy",
            Tool::Xclip => "xclip",
            Tool::Xsel => "xsel",
            Tool::Pbcopy => "pbcopy",
        }
    }

    /// The text goes in on stdin, as UTF-8, line breaks as copied.
    fn args(self) -> &'static [&'static str] {
        match self {
            // Named as text: wl-copy guesses the type from the content, and a
            // guess other than text breaks pasting into programs that ask for
            // text (its manual's own caveat).
            Tool::WlCopy => &["--type", "text/plain;charset=utf-8"],
            Tool::Xclip => &["-selection", "clipboard", "-in"],
            Tool::Xsel => &["--clipboard", "--input"],
            Tool::Pbcopy => &[],
        }
    }
}

/// Whether a copy also goes to this machine's clipboard: the setting is on,
/// this is not WSL (Windows' clipboard is `winclip`'s), and the terminal is
/// not across an SSH connection.
pub fn wanted(on: bool, wsl: bool, remote: bool, text: &str) -> bool {
    on && !wsl && !remote && !text.is_empty()
}

/// The tool for this machine: macOS's (`mac`), else the one for the display
/// the server's environment names, among those `has` finds.
pub fn tool(
    mac: bool,
    env: impl Fn(&str) -> Option<String>,
    has: impl Fn(&str) -> bool,
) -> Option<Tool> {
    let set = |v: &str| env(v).is_some_and(|s| !s.is_empty());
    let pick = |ts: &[Tool]| ts.iter().copied().find(|t| has(t.name()));
    if mac {
        pick(&[Tool::Pbcopy])
    } else if set("WAYLAND_DISPLAY") {
        // An X11 tool still works under Xwayland when wl-copy is missing.
        pick(&[Tool::WlCopy]).or_else(|| {
            if set("DISPLAY") {
                pick(&[Tool::Xclip, Tool::Xsel])
            } else {
                None
            }
        })
    } else if set("DISPLAY") {
        pick(&[Tool::Xclip, Tool::Xsel])
    } else {
        None
    }
}

/// The tool for the machine this server runs on, from its own environment.
pub fn local_tool() -> Option<Tool> {
    tool(
        cfg!(target_os = "macos"),
        |v| std::env::var(v).ok(),
        on_path,
    )
}

/// Whether an executable named `name` is in a `$PATH` directory.
fn on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| executable(&d.join(name))))
}

fn executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Where a copy goes, for `ranma health`: the terminal always, and which
/// clipboard ranma sets itself, if any. `tool` is asked only when it counts.
pub fn describe(
    remote: bool,
    wsl: bool,
    windows_clipboard: bool,
    system_clipboard: bool,
    tool: impl FnOnce() -> Option<Tool>,
) -> String {
    let osc = "the terminal (OSC 52)";
    if remote {
        format!("{osc} only: it is attached over ssh, and its clipboard is on its own machine")
    } else if wsl {
        if windows_clipboard {
            format!("{osc} and Windows' clipboard (powershell.exe)")
        } else {
            format!("{osc} only: windows_clipboard is off")
        }
    } else if !system_clipboard {
        format!("{osc} only: system_clipboard is off")
    } else {
        match tool() {
            Some(t) => format!("{osc} and this machine's clipboard ({})", t.name()),
            None => format!(
                "{osc} only: no wl-copy, xclip, xsel or pbcopy for this display; \
                 a terminal that ignores OSC 52 copies nothing"
            ),
        }
    }
}

/// The thread writing this machine's clipboard with `tool`; a failure is a
/// toast, once until a copy works again.
pub fn spawn(tool: Tool, app: Sender<AppEvent>) -> Option<crate::winclip::Writer> {
    crate::winclip::Writer::spawn_with(
        "sysclip",
        "clipboard",
        once_per_streak(move |text| set(tool, text)),
        app,
    )
}

/// `write`, with every failure after the first of a run of them kept quiet. A
/// server outliving the desktop session it started in (a display that is
/// gone, a `WAYLAND_DISPLAY` that names no socket) fails every copy the same
/// way, and a toast at each one would bury what the person is doing, when the
/// terminal may well be taking the copies over OSC 52 meanwhile.
fn once_per_streak(
    mut write: impl FnMut(&str) -> Result<(), String>,
) -> impl FnMut(&str) -> Result<(), String> {
    let mut failing = false;
    move |text| match write(text) {
        Ok(()) => {
            failing = false;
            Ok(())
        }
        Err(_) if failing => Ok(()),
        Err(why) => {
            failing = true;
            Err(format!("{why} (said once, until a copy works again)"))
        }
    }
}

/// Set the clipboard to `text` with `tool`.
fn set(tool: Tool, text: &str) -> Result<(), String> {
    let mut cmd = Command::new(tool.name());
    cmd.args(tool.args());
    run(&mut cmd, text, TIMEOUT).map_err(|e| format!("{}: {e}", tool.name()))
}

/// Run `cmd` with `text` on stdin until it exits. Its output goes to files,
/// not pipes: wl-copy, xclip and xsel fork a server that keeps the clipboard
/// and inherits the descriptors, and a pipe would stay open while it lives,
/// so reading one to its end waits until the next copy replaces it.
fn run(cmd: &mut Command, text: &str, timeout: Duration) -> Result<(), String> {
    let stdin = crate::winclip::stdin_file(text)?;
    let mut err = crate::winclip::stdin_file("")?;
    cmd.stdin(Stdio::from(stdin))
        .stdout(Stdio::null())
        .stderr(Stdio::from(err.try_clone().map_err(|e| e.to_string())?));
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer in {}s", timeout.as_secs_f64()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    if status.success() {
        return Ok(());
    }
    let mut why = String::new();
    let _ = err.rewind();
    let _ = err.take(4096).read_to_string(&mut why);
    let why = why.trim();
    Err(match (status.code(), why.is_empty()) {
        (Some(c), true) => format!("exited with {c}"),
        (None, true) => "killed by a signal".into(),
        (_, false) => why.lines().next().unwrap_or(why).to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(vars: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        let vars = vars.to_vec();
        move |v| {
            vars.iter()
                .find(|(k, _)| *k == v)
                .map(|(_, x)| x.to_string())
        }
    }

    fn all(_: &str) -> bool {
        true
    }

    #[test]
    fn only_a_local_terminal_outside_wsl_gets_this_machines_clipboard() {
        assert!(wanted(true, false, false, "x"));
        assert!(!wanted(false, false, false, "x"), "turned off");
        assert!(!wanted(true, true, false, "x"), "WSL is winclip's");
        assert!(!wanted(true, false, true, "x"), "a terminal across ssh");
        assert!(!wanted(true, false, false, ""), "nothing to copy");
    }

    #[test]
    fn the_tool_follows_the_display_the_server_was_started_on() {
        let wl = env(&[("WAYLAND_DISPLAY", "wayland-1"), ("DISPLAY", ":0")]);
        assert_eq!(tool(false, &wl, all), Some(Tool::WlCopy));
        assert_eq!(
            tool(false, &wl, |n| n == "xclip"),
            Some(Tool::Xclip),
            "Xwayland, when wl-copy is missing"
        );
        assert_eq!(
            tool(false, env(&[("WAYLAND_DISPLAY", "w")]), |n| n == "xclip"),
            None,
            "no X display to reach it on"
        );
        assert_eq!(
            tool(false, env(&[("DISPLAY", ":0")]), all),
            Some(Tool::Xclip)
        );
        assert_eq!(
            tool(false, env(&[("DISPLAY", ":0")]), |n| n == "xsel"),
            Some(Tool::Xsel)
        );
        assert_eq!(
            tool(false, env(&[("DISPLAY", "")]), all),
            None,
            "empty is unset"
        );
        assert_eq!(tool(false, env(&[]), all), None, "a console or a server");
        assert_eq!(tool(true, env(&[]), all), Some(Tool::Pbcopy));
        assert_eq!(tool(false, &wl, |_| false), None, "nothing installed");
    }

    #[test]
    fn health_says_where_a_copy_goes() {
        let never = || -> Option<Tool> { panic!("not asked") };
        assert!(describe(true, false, true, true, never).contains("over ssh"));
        assert!(describe(false, true, true, true, never).contains("powershell.exe"));
        assert!(describe(false, true, false, true, never).contains("windows_clipboard is off"));
        assert!(describe(false, false, true, false, never).contains("system_clipboard is off"));
        assert_eq!(
            describe(false, false, true, true, || Some(Tool::WlCopy)),
            "the terminal (OSC 52) and this machine's clipboard (wl-copy)"
        );
        assert!(describe(false, false, true, true, || None).contains("copies nothing"));
    }

    #[test]
    fn a_failure_that_repeats_is_said_once_until_a_copy_works() {
        let results = std::cell::RefCell::new(vec![Err("a"), Err("b"), Ok(()), Err("c")]);
        let mut w = once_per_streak(|_| results.borrow_mut().remove(0).map_err(String::from));
        assert_eq!(
            w("x").unwrap_err(),
            "a (said once, until a copy works again)"
        );
        assert_eq!(w("x"), Ok(()), "the same failure again is quiet");
        assert_eq!(w("x"), Ok(()));
        assert!(
            w("x").unwrap_err().starts_with("c"),
            "after a success, said again"
        );
    }

    #[test]
    fn each_tool_reads_text_from_stdin_into_the_clipboard() {
        assert!(Tool::WlCopy.args().contains(&"text/plain;charset=utf-8"));
        assert_eq!(Tool::Xclip.args(), ["-selection", "clipboard", "-in"]);
        assert_eq!(Tool::Xsel.args(), ["--clipboard", "--input"]);
        assert!(Tool::Pbcopy.args().is_empty());
    }

    #[test]
    fn the_text_reaches_the_tool_unchanged() {
        let dir = crate::paste::private_dir("ranma-sysclip-test").unwrap();
        let out = dir.join(format!("out-{}", std::process::id()));
        let text = "日本語\nline two ✓\n";
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!("cat > '{}'", out.display()));
        run(&mut cmd, text, TIMEOUT).unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), text);
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn a_server_forked_off_does_not_hold_the_copy_up() {
        // wl-copy's shape: the parent exits, a child keeps stdout and stderr.
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("(sleep 3 &) ; exit 0");
        let t = Instant::now();
        run(&mut cmd, "x", TIMEOUT).unwrap();
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }

    #[test]
    fn a_failure_says_why() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("echo 'Error: cannot open display' >&2; exit 1");
        assert_eq!(
            run(&mut cmd, "x", TIMEOUT).unwrap_err(),
            "Error: cannot open display"
        );
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("exit 3");
        assert_eq!(run(&mut cmd, "x", TIMEOUT).unwrap_err(), "exited with 3");
        assert!(
            run(&mut Command::new("ranma-no-such-tool"), "x", TIMEOUT).is_err(),
            "a tool that went missing"
        );
    }

    #[test]
    fn a_tool_that_hangs_is_given_up_on() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("sleep 5");
        let e = run(&mut cmd, "x", Duration::from_millis(100)).unwrap_err();
        assert_eq!(e, "no answer in 0.1s");
    }

    #[test]
    fn a_path_lookup_finds_executables_only() {
        assert!(on_path("sh"));
        assert!(!on_path("ranma-no-such-tool"));
        let dir = crate::paste::private_dir("ranma-sysclip-test").unwrap();
        let plain = dir.join(format!("plain-{}", std::process::id()));
        std::fs::write(&plain, "").unwrap();
        assert!(!executable(&plain), "not executable");
        assert!(!executable(&dir), "a directory");
        let _ = std::fs::remove_file(plain);
    }
}
