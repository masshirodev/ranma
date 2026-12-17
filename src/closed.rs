//! Panes closed by hand, remembered (DESIGN.md, "A closed pane is
//! remembered, not kept").
//!
//! A pane closed with `close_pane` is gone with its process: its shell is
//! hung up as it closes. What can be kept is what it was: its name and
//! title, the directory it was in, the command in its foreground, and the
//! end of what it showed. `reopen_pane` starts a new shell there and runs
//! the command again; `closed_panes` lists them, and shows the text of one
//! that cannot be started again the same way (a conversation, a REPL).
//!
//! `$XDG_STATE_HOME/ranma/closed/` holds `index.toml`, newest first, and
//! one text file per pane. Every server writes the same index, so a pane
//! closed in one terminal is reopened from another. Pure apart from the
//! files: the app captures and spawns.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The index's format. A build that does not know it says so rather than
/// guessing.
pub const VERSION: u32 = 1;

/// How many closed panes are kept: older ones go, with their text.
pub const KEEP: usize = 50;

/// How many lines of a pane's text are kept: the end of its scrollback and
/// its screen. Enough for a conversation's last stretch, at about 100 kB.
pub const LINES: usize = 1000;

/// `$XDG_STATE_HOME/ranma/closed`.
pub fn dir() -> Option<PathBuf> {
    crate::os::state_home().map(|d| d.join("ranma").join("closed"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    pub version: u32,
    /// Newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panes: Vec<Closed>,
}

/// One pane, as it was when it was closed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Closed {
    /// When, in seconds since the epoch.
    pub closed: u64,
    /// The server it was closed in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server: String,
    /// The name it was given (`rename_pane`), put back when it reopens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its title as its program set it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// The program in its foreground (`claude`, `nvim`, `zsh`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    /// The directory it was in, `~` for home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The command line in its foreground, when that was not its shell:
    /// what a reopen runs again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The file beside the index holding the end of what it showed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Reopened already: still listed, so its text can be read, but
    /// `reopen_pane` goes past it to the one closed before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reopened: bool,
}

impl Closed {
    /// What it is called in a list: its name, its title, its program, or
    /// `shell`.
    pub fn label(&self) -> &str {
        self.name
            .as_deref()
            .filter(|n| !n.is_empty())
            .or(Some(self.title.as_str()).filter(|t| !t.is_empty()))
            .or(self.program.as_deref())
            .unwrap_or("shell")
    }

    /// The line beside the label: what ran, where, how long ago.
    pub fn detail(&self, now: u64) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(c) = self.command.as_deref().or(self.program.as_deref())
            && c != self.label()
        {
            parts.push(c.to_string());
        }
        if let Some(d) = &self.cwd {
            parts.push(d.clone());
        }
        parts.push(ago(now, self.closed));
        if self.reopened {
            parts.push("reopened".into());
        }
        parts.join(" · ")
    }
}

/// `just now`, `40s ago`, `5m ago`, `3h ago`, `2d ago`.
pub fn ago(now: u64, then: u64) -> String {
    let s = now.saturating_sub(then);
    match s {
        0..5 => "just now".into(),
        5..60 => format!("{s}s ago"),
        60..3600 => format!("{}m ago", s / 60),
        3600..86400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86400),
    }
}

/// The index in `dir`; none yet is an empty one.
pub fn read(dir: &Path) -> Result<Index> {
    let path = dir.join("index.toml");
    let src = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Index {
                version: VERSION,
                panes: Vec::new(),
            });
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let idx: Index = toml::from_str(&src).with_context(|| path.display().to_string())?;
    if idx.version != VERSION {
        bail!(
            "{}: format {}, and this build reads {VERSION}",
            path.display(),
            idx.version
        );
    }
    Ok(idx)
}

fn write(dir: &Path, idx: &Index) -> Result<()> {
    let text = format!(
        "# Panes closed by hand, newest first: what reopen_pane and closed_panes\n# read. Each one's text is in the file it names.\n{}",
        toml::to_string(idx).context("writing the closed panes")?
    );
    crate::restore::write(&dir.join("index.toml"), &text)
}

/// The text file of a pane closed at `closed`: unique per pane, sorted by time.
fn text_name(c: &Closed, pane: u64) -> String {
    let server: String = c
        .server
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect();
    format!("{}-{server}-{pane}.txt", c.closed)
}

/// What the text file holds: a header saying what the pane was, then its
/// lines, the empty ones at the end dropped.
pub fn render_text(c: &Closed, lines: &[String]) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n", c.label()));
    if let Some(cmd) = c.command.as_deref().or(c.program.as_deref()) {
        out.push_str(&format!("# ran: {cmd}\n"));
    }
    if let Some(d) = &c.cwd {
        out.push_str(&format!("# in: {d}\n"));
    }
    if !c.title.is_empty() && c.title != c.label() {
        out.push_str(&format!("# title: {}\n", c.title));
    }
    out.push_str(&format!(
        "# closed in server {} at {} (seconds since the epoch)\n\n",
        if c.server.is_empty() { "-" } else { &c.server },
        c.closed
    ));
    let end = lines
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map_or(0, |i| i + 1);
    for l in &lines[..end] {
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// Remember `c`, with `lines` as its text, newest first; past [`KEEP`], the
/// oldest go with their text. `pane` is its id in its server, for the text
/// file's name.
pub fn add(dir: &Path, mut c: Closed, pane: u64, lines: &[String]) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = text_name(&c, pane);
    std::fs::write(dir.join(&name), render_text(&c, lines))
        .with_context(|| format!("writing {}", dir.join(&name).display()))?;
    c.text = Some(name);
    // An index this build cannot read is started over rather than refused:
    // what it held is history, and closing a pane must not fail on it.
    let mut idx = read(dir).unwrap_or_else(|_| Index {
        version: VERSION,
        panes: Vec::new(),
    });
    idx.version = VERSION;
    idx.panes.insert(0, c);
    for gone in idx.panes.split_off(KEEP.min(idx.panes.len())) {
        if let Some(t) = gone.text {
            let _ = std::fs::remove_file(dir.join(t));
        }
    }
    write(dir, &idx)
}

/// The newest pane not reopened yet, by its place in the index.
pub fn last_open(idx: &Index) -> Option<usize> {
    idx.panes.iter().position(|c| !c.reopened)
}

/// Mark the pane at `i` reopened.
pub fn mark_reopened(dir: &Path, i: usize) -> Result<()> {
    let mut idx = read(dir)?;
    if let Some(c) = idx.panes.get_mut(i) {
        c.reopened = true;
        write(dir, &idx)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(closed: u64, title: &str) -> Closed {
        Closed {
            closed,
            server: "1".into(),
            title: title.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_pane_is_listed_newest_first_with_its_text() {
        let dir = crate::scratch::dir("closed-add");
        add(&dir, pane(10, "first"), 1, &["a".into()]).unwrap();
        let mut second = pane(20, "second");
        second.command = Some("claude".into());
        second.cwd = Some("~/projects".into());
        add(&dir, second, 2, &["hello".into(), "".into(), "  ".into()]).unwrap();
        let idx = read(&dir).unwrap();
        assert_eq!(idx.panes.len(), 2);
        assert_eq!(idx.panes[0].title, "second");
        let text = std::fs::read_to_string(dir.join(idx.panes[0].text.as_ref().unwrap())).unwrap();
        assert!(text.starts_with("# second\n# ran: claude\n# in: ~/projects\n"));
        // Trailing blank rows of the screen are dropped.
        assert!(text.ends_with("\n\nhello\n"), "{text:?}");
    }

    #[test]
    fn past_the_limit_the_oldest_go_with_their_text() {
        let dir = crate::scratch::dir("closed-keep");
        for i in 0..KEEP as u64 + 2 {
            add(&dir, pane(i, &format!("p{i}")), i, &[]).unwrap();
        }
        let idx = read(&dir).unwrap();
        assert_eq!(idx.panes.len(), KEEP);
        assert_eq!(idx.panes[0].title, format!("p{}", KEEP + 1));
        let files = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == "txt")
            })
            .count();
        assert_eq!(files, KEEP);
    }

    #[test]
    fn reopening_skips_what_was_reopened_and_keeps_it_listed() {
        let dir = crate::scratch::dir("closed-reopen");
        add(&dir, pane(1, "old"), 1, &[]).unwrap();
        add(&dir, pane(2, "new"), 2, &[]).unwrap();
        let idx = read(&dir).unwrap();
        assert_eq!(last_open(&idx), Some(0));
        mark_reopened(&dir, 0).unwrap();
        let idx = read(&dir).unwrap();
        assert_eq!(last_open(&idx), Some(1));
        assert!(idx.panes[0].reopened);
        mark_reopened(&dir, 1).unwrap();
        assert_eq!(last_open(&read(&dir).unwrap()), None);
        // Past the end is nothing to mark, not an error.
        mark_reopened(&dir, 9).unwrap();
    }

    #[test]
    fn no_index_is_an_empty_one_and_a_foreign_one_is_refused_then_replaced() {
        let dir = crate::scratch::dir("closed-read");
        assert!(read(&dir).unwrap().panes.is_empty());
        std::fs::write(dir.join("index.toml"), "version = 9\n").unwrap();
        assert!(read(&dir).unwrap_err().to_string().contains("format 9"));
        add(&dir, pane(1, "kept"), 1, &[]).unwrap();
        assert_eq!(read(&dir).unwrap().panes.len(), 1);
        std::fs::write(dir.join("index.toml"), "nonsense = [").unwrap();
        assert!(read(&dir).is_err());
    }

    #[test]
    fn a_label_and_detail_say_what_it_was() {
        let mut c = pane(100, "");
        assert_eq!(c.label(), "shell");
        c.program = Some("zsh".into());
        assert_eq!(c.label(), "zsh");
        assert_eq!(c.detail(100), "just now");
        c.title = "fix the login".into();
        c.command = Some("claude --resume".into());
        c.cwd = Some("~/projects/kumiko".into());
        c.reopened = true;
        assert_eq!(
            c.detail(100 + 300),
            "claude --resume · ~/projects/kumiko · 5m ago · reopened"
        );
        c.name = Some("api".into());
        assert_eq!(c.label(), "api");
        // A command that is the label is not said twice.
        let mut n = pane(0, "");
        n.program = Some("htop".into());
        assert_eq!(n.detail(0), "just now");
        let text = render_text(&c, &[]);
        assert!(text.contains("# title: fix the login\n"), "{text}");
    }

    #[test]
    fn ago_reads_as_a_person_would() {
        assert_eq!(ago(10, 10), "just now");
        assert_eq!(ago(50, 10), "40s ago");
        assert_eq!(ago(10 + 125, 10), "2m ago");
        assert_eq!(ago(7200, 0), "2h ago");
        assert_eq!(ago(3 * 86400, 0), "3d ago");
        assert_eq!(ago(0, 10), "just now");
    }

    #[test]
    fn the_directory_is_under_the_state_home() {
        if let Some(d) = dir() {
            assert!(d.ends_with("ranma/closed"));
        }
    }
}
