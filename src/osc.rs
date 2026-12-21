//! The few OSC sequences ranma wants that alacritty_terminal drops: shell
//! marks (OSC 133), the shell's directory (OSC 7) and desktop notifications
//! (OSC 9, OSC 777).
//!
//! This sits on the PTY path, before the bytes reach the emulator, so it must
//! cost next to nothing: a read with no ESC in it is one search for the byte
//! and done. Only after `ESC ]` does it look at bytes one by one, and only
//! until the sequence ends or runs past `MAX`, which ends the looking. A
//! sequence split across reads is followed through the split. The emulator
//! still sees everything; the one thing added is a tag on the character a
//! shell mark lands on (below), so the marks can be found in the grid later.
//!
//! **Tags.** The emulator parses on its own thread, holding the terminal, so
//! where the cursor was when a mark went by cannot be read from here, and
//! read later it has moved on. Instead what is printed after a mark is put
//! in an OSC 8 link whose address is [`TAG`], a number and the marks
//! (`ranma:133:7:D2.A`): the grid keeps it on those cells through scrolling
//! and reflow, it goes when the scrollback does, and `pane:marks()` reads it
//! back. An output's tag (`C`) covers one character. A prompt's (`A`, `B`)
//! stays open until the next mark: shells draw their prompt again over
//! itself (powerlevel10k's transient prompt on Enter, zsh on a resize, the
//! `%` of PROMPT_SP), and a one-cell tag drawn over is gone. A `B` in a
//! prompt carries that prompt's `A` (and the `D` before it) after a `^`
//! (`ranma:133:9:B^7.D0.A`, 7 being the `A`'s tag): the `B` ends the `A`'s
//! run, and a prompt drawn again after its `B` (powerlevel10k's
//! `reset-prompt`, which redraws two lines from the top) is drawn under the
//! `B`'s tag, so the `A`'s cells are gone and only the carried copy says
//! where the prompt starts.
//! Hints and `link_at` leave these links out. While a tag waits for its
//! character, escape sequences are followed whole, so it never lands inside
//! one; a program's own open link is never cut by one (no tag then).

use std::time::{Duration, Instant};

/// Longer than any mark, notification or nested ranma's report worth keeping.
pub const MAX: usize = 16 * 1024;

/// The address of a shell mark's tag (see the module's doc).
pub const TAG: &str = "ranma:133:";

/// Whether an OSC 8 link's address is a program's, not a tag of ours.
pub fn is_users_link(uri: &str) -> bool {
    !uri.starts_with(TAG)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    /// A command started (133;C), with its command line when the shell put
    /// it in the mark (kitty's `cmdline_url=`, or `cmdline=`).
    CommandStarted { command: Option<String> },
    /// The shell said where it is (OSC 7, `file://host/path`): the host as
    /// written (the far one in a pane running ssh) and the path, decoded.
    Cwd { host: String, path: String },
    /// A command ran to its end (133;D after 133;C): its status if the shell
    /// said, and how long it ran.
    CommandFinished {
        exit: Option<i32>,
        duration: Duration,
    },
    /// A program asked for a desktop notification (OSC 9, or 777;notify).
    Notify { title: String, body: String },
    /// A ranma starting in the pane asks whether a ranma draws around it
    /// (`nestbar::HELLO`).
    RanmaHello,
    /// A ranma in the pane reports its workspaces (JSON; see `nestbar`).
    RanmaReport(String),
    /// A ranma in the pane asks this one to run `paste_image` for it.
    RanmaPasteImage,
    /// A ranma in the pane asks this one to open a file of its machine here
    /// (`nestbar::open_here_osc`): the path there.
    RanmaOpenHere(String),
    /// A ranma in the pane asks this one to download a file of its machine
    /// into Downloads here (`nestbar::download_here_osc`): the path there.
    RanmaDownloadHere(String),
    /// A ranma in the pane sends every toast it has up (JSON; see
    /// `nestbar::toasts_osc`), for this one to show in its own stack.
    RanmaToasts(String),
    /// A ranma in the pane says which terminals it is shown on and shows
    /// (JSON; see `nestbar::terminals_osc`).
    RanmaTerminals(String),
    /// A kitty graphics command (`ESC _ G ... ESC \`), its body from the
    /// `G` (see `graphics`).
    Graphics(Vec<u8>),
    /// Tag what is printed from where the scan stopped with these shell
    /// marks (`7:D2.A`: a number of its own, then the marks; see the
    /// module's doc). A `run` stays open until the next tag: a prompt, which
    /// the shell may draw again over itself.
    Tag { kinds: String, run: bool },
}

/// Longer than any graphics command a program sends (they chunk at 4 KiB).
const APC_MAX: usize = 8 << 20;

#[derive(Debug, Default)]
enum State {
    #[default]
    Ground,
    /// Just read ESC.
    Esc,
    /// Inside `ESC ]`, collecting the payload.
    Osc,
    /// Inside an OSC, just read ESC: `\` ends it.
    OscEsc,
    /// An OSC too long to be one of ours: skipped to its end.
    Skip,
    SkipEsc,
    /// Inside `ESC _`, collecting a graphics command (the `G` checked
    /// first: any other APC is skipped).
    Apc,
    ApcEsc,
    /// While a tag waits for its character, the sequences a printable byte
    /// can sit inside are followed to their end: a CSI's parameters, and an
    /// escape's intermediates (`ESC ( B`).
    Csi,
    EscInter,
}

#[derive(Debug, Default)]
pub struct Scanner {
    state: State,
    payload: Vec<u8>,
    /// When the running command started (133;C), if one is running.
    started: Option<Instant>,
    /// Shell marks waiting for the next printed character to be tagged.
    pending: Vec<String>,
    /// Tags so far: each one's number, so two alike are two marks.
    tags: u64,
    /// The prompt drawn now: the number and marks of the tag its `A` went
    /// in, carried by its `B`s (see the module's doc). None once its command
    /// starts.
    prompt: Option<(u64, String)>,
    /// A program's own OSC 8 link is open: a tag would end it, so none.
    link_open: bool,
}

impl Scanner {
    /// The shell said its command line starts here (133;B) and has printed
    /// nothing since: nothing is typed yet, and the cursor is where typing
    /// goes. A `B` tag lands only on a character, so the grid cannot say it.
    pub fn input_waiting(&self) -> bool {
        self.pending.last().is_some_and(|k| k == "B")
    }

    /// Feed bytes as read from the PTY; returns what they finished saying.
    pub fn feed(&mut self, bytes: &[u8], now: Instant) -> Vec<Mark> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            let (marks, used) = self.feed_until_graphics(&bytes[at..], now);
            // Tags say where to put bytes, which only the PTY reader does.
            out.extend(marks.into_iter().filter(|m| !matches!(m, Mark::Tag { .. })));
            at += used;
        }
        out
    }

    /// [`feed`](Self::feed), stopping right after a graphics command: what
    /// was said, and how many bytes were looked at. The PTY reader puts an
    /// image's placeholders into the output at exactly that point.
    pub fn feed_until_graphics(&mut self, bytes: &[u8], now: Instant) -> (Vec<Mark>, usize) {
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if matches!(self.state, State::Ground) && !self.pending.is_empty() {
                // A tag waits: the next printed byte is its character, unless
                // a sequence starts first. Controls (CR, LF, BS) print nothing.
                let rest = &bytes[i..];
                match rest
                    .iter()
                    .position(|b| *b == 0x1b || (*b >= 0x20 && *b != 0x7f))
                {
                    Some(p) if rest[p] == 0x1b => {
                        i += p + 1;
                        self.state = State::Esc;
                    }
                    Some(p) => {
                        let kinds = std::mem::take(&mut self.pending);
                        let run = kinds.iter().any(|k| k == "A" || k == "B");
                        self.tags += 1;
                        let mut tag = kinds.join(".");
                        if kinds.iter().any(|k| k == "A") {
                            self.prompt = Some((self.tags, tag.clone()));
                        } else if kinds.iter().any(|k| k == "B")
                            && let Some((n, prompt)) = &self.prompt
                        {
                            tag = format!("{tag}^{n}.{prompt}");
                        }
                        out.push(Mark::Tag {
                            kinds: format!("{}:{tag}", self.tags),
                            run,
                        });
                        return (out, i + p);
                    }
                    None => return (out, bytes.len()),
                }
                continue;
            }
            if matches!(self.state, State::Ground) {
                // The hot path: nothing to do until an ESC.
                match bytes[i..].iter().position(|b| *b == 0x1b) {
                    Some(p) => {
                        i += p + 1;
                        self.state = State::Esc;
                    }
                    None => return (out, bytes.len()),
                }
                continue;
            }
            // A graphics command is mostly base64: taken whole up to the
            // next ESC, not byte by byte.
            if matches!(self.state, State::Apc) {
                let rest = &bytes[i..];
                let end = rest.iter().position(|b| *b == 0x1b).unwrap_or(rest.len());
                if self.payload.len() + end <= APC_MAX {
                    self.payload.extend_from_slice(&rest[..end]);
                } else {
                    self.state = State::Skip;
                    continue;
                }
                i += end;
                if i < bytes.len() {
                    i += 1;
                    self.state = State::ApcEsc;
                }
                continue;
            }
            let b = bytes[i];
            i += 1;
            self.state = match std::mem::take(&mut self.state) {
                State::Ground => unreachable!("handled above"),
                State::Esc if b == b']' => {
                    self.payload.clear();
                    State::Osc
                }
                State::Esc if b == b'_' => {
                    self.payload.clear();
                    State::Apc
                }
                State::Esc if b == 0x1b => State::Esc,
                // Only while a tag waits: otherwise ground skips to the next
                // ESC anyway, and these cost nothing.
                State::Esc if !self.pending.is_empty() && b == b'[' => State::Csi,
                State::Esc if !self.pending.is_empty() && (0x20..=0x2f).contains(&b) => {
                    State::EscInter
                }
                State::Esc if !self.pending.is_empty() && matches!(b, b'P' | b'X' | b'^') => {
                    State::Skip
                }
                State::Esc => State::Ground,
                State::Csi if (0x40..=0x7e).contains(&b) => State::Ground,
                State::Csi if b == 0x1b => State::Esc,
                State::Csi => State::Csi,
                State::EscInter if (0x30..=0x7e).contains(&b) => State::Ground,
                State::EscInter if b == 0x1b => State::Esc,
                State::EscInter => State::EscInter,
                State::Osc | State::OscEsc if b == 0x07 => {
                    self.finish(now, &mut out);
                    State::Ground
                }
                State::OscEsc if b == b'\\' => {
                    self.finish(now, &mut out);
                    State::Ground
                }
                // ESC not followed by `\` inside an OSC: the OSC is cut off
                // and a new sequence starts, as a terminal would take it.
                State::OscEsc if b == b']' => {
                    self.payload.clear();
                    State::Osc
                }
                State::OscEsc => State::Ground,
                State::Osc if b == 0x1b => State::OscEsc,
                State::Osc if self.payload.len() >= MAX => State::Skip,
                State::Osc => {
                    self.payload.push(b);
                    State::Osc
                }
                State::Apc => unreachable!("handled above"),
                State::ApcEsc if b == b'\\' => {
                    if self.payload.first() == Some(&b'G') {
                        out.push(Mark::Graphics(std::mem::take(&mut self.payload)));
                        self.state = State::Ground;
                        return (out, i);
                    }
                    self.payload.clear();
                    State::Ground
                }
                // An ESC inside the command that does not end it: as with an
                // OSC, a new sequence starts.
                State::ApcEsc if b == b'_' => {
                    self.payload.clear();
                    State::Apc
                }
                State::ApcEsc if b == b']' => {
                    self.payload.clear();
                    State::Osc
                }
                State::ApcEsc => State::Ground,
                State::Skip | State::SkipEsc if b == 0x07 => State::Ground,
                State::SkipEsc if b == b'\\' => State::Ground,
                State::Skip if b == 0x1b => State::SkipEsc,
                State::Skip | State::SkipEsc => State::Skip,
            };
        }
        (out, bytes.len())
    }

    fn finish(&mut self, now: Instant, out: &mut Vec<Mark>) {
        let payload = String::from_utf8_lossy(&self.payload).into_owned();
        self.payload.clear();
        let mut parts = payload.splitn(2, ';');
        let (code, rest) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        match code {
            "133" => {
                let mut f = rest.split(';');
                let kind = f.next();
                let exit: Option<i32> = if kind == Some("D") {
                    f.next().and_then(|s| s.trim().parse().ok())
                } else {
                    None
                };
                // A command started or ended: no prompt is being drawn.
                if matches!(kind, Some("C" | "D")) {
                    self.prompt = None;
                }
                match kind {
                    Some("C") => {
                        self.started = Some(now);
                        // `cmdline=` is the rest of the mark, `;` and all.
                        let params = rest.split_once(';').map(|(_, p)| p).unwrap_or("");
                        let command = params
                            .split(';')
                            .find_map(|p| p.strip_prefix("cmdline_url=").and_then(percent_decode))
                            .or_else(|| {
                                params
                                    .find("cmdline=")
                                    .map(|i| params[i + "cmdline=".len()..].to_string())
                            });
                        out.push(Mark::CommandStarted { command });
                    }
                    // D without a C before it is a prompt after nothing ran
                    // (the shell's first prompt, or an empty Enter).
                    Some("D") => {
                        if let Some(start) = self.started.take() {
                            out.push(Mark::CommandFinished {
                                exit,
                                duration: now.saturating_duration_since(start),
                            });
                        }
                    }
                    _ => {}
                }
                if !self.link_open {
                    match kind {
                        Some(k @ ("A" | "B" | "C")) => self.pending.push(k.to_string()),
                        Some("D") => self.pending.push(format!(
                            "D{}",
                            exit.map(|e| e.to_string()).unwrap_or_default()
                        )),
                        _ => {}
                    }
                }
            }
            // A program's link: `8;params;uri`, an empty uri ending it.
            "8" => {
                let uri = rest.split_once(';').map(|(_, u)| u).unwrap_or("");
                if is_users_link(uri) {
                    self.link_open = !uri.is_empty();
                }
            }
            "7" => {
                if let Some((host, path)) = file_url(rest) {
                    out.push(Mark::Cwd { host, path });
                }
            }
            // OSC 9 is also ConEmu's family of `9;N;...` commands (progress
            // bars, mostly): a digit and a semicolon is one of those, not text.
            "9" if !rest.is_empty() && !is_conemu(rest) => out.push(Mark::Notify {
                title: String::new(),
                body: rest.to_string(),
            }),
            crate::nestbar::OSC => match rest {
                "?" => out.push(Mark::RanmaHello),
                "paste-image" => out.push(Mark::RanmaPasteImage),
                r => {
                    if let Some(json) = r.strip_prefix("report;") {
                        out.push(Mark::RanmaReport(json.to_string()));
                    } else if let Some(json) = r.strip_prefix("toasts;") {
                        out.push(Mark::RanmaToasts(json.to_string()));
                    } else if let Some(json) = r.strip_prefix("terminals;") {
                        out.push(Mark::RanmaTerminals(json.to_string()));
                    } else if let Some(path) = r
                        .strip_prefix("open-here;")
                        .and_then(crate::nestbar::open_here_path)
                    {
                        out.push(Mark::RanmaOpenHere(path));
                    } else if let Some(path) = r
                        .strip_prefix("download-here;")
                        .and_then(crate::nestbar::open_here_path)
                    {
                        out.push(Mark::RanmaDownloadHere(path));
                    }
                }
            },
            "777" => {
                let mut f = rest.splitn(3, ';');
                if f.next() == Some("notify") {
                    out.push(Mark::Notify {
                        title: f.next().unwrap_or("").to_string(),
                        body: f.next().unwrap_or("").to_string(),
                    });
                }
            }
            _ => {}
        }
    }
}

fn is_conemu(rest: &str) -> bool {
    let mut c = rest.chars();
    c.next().is_some_and(|d| d.is_ascii_digit()) && matches!(c.next(), Some(';') | None)
}

/// `file://host/path` as OSC 7 carries it: the host (empty for `file:///`)
/// and the path with its `%XX` escapes decoded. Anything else is not one.
fn file_url(s: &str) -> Option<(String, String)> {
    let rest = s.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    Some((host.to_string(), percent_decode(path)?))
}

/// `%XX` escapes decoded; `None` when the result is not UTF-8.
fn percent_decode(path: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(path.len());
    let raw = path.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        match (raw[i], raw.get(i + 1..i + 3)) {
            (b'%', Some(hex)) => match u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16) {
                Ok(b) => {
                    bytes.push(b);
                    i += 3;
                    continue;
                }
                Err(_) => bytes.push(b'%'),
            },
            (b, _) => bytes.push(b),
        }
        i += 1;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_timed_from_c_to_d() {
        let t0 = Instant::now();
        let mut s = Scanner::default();
        assert!(
            s.feed(b"\x1b]133;D;0\x07\x1b]133;A\x07$ ", t0).is_empty(),
            "D with no C"
        );
        assert_eq!(
            s.feed(b"make\r\n\x1b]133;C\x07building...", t0),
            vec![Mark::CommandStarted { command: None }]
        );
        let later = t0 + Duration::from_secs(42);
        assert_eq!(
            s.feed(b"done\r\n\x1b]133;D;2\x1b\\\x1b]133;A\x07$ ", later),
            vec![Mark::CommandFinished {
                exit: Some(2),
                duration: Duration::from_secs(42)
            }]
        );
        // Once only: the next D has no C before it.
        assert!(s.feed(b"\x1b]133;D;0\x07", later).is_empty());
    }

    /// Feed it as the reader does: stopping at each tag, which says where
    /// its character starts.
    fn tags(s: &mut Scanner, bytes: &[u8]) -> Vec<(usize, String)> {
        let t = Instant::now();
        let (mut at, mut out) = (0, Vec::new());
        while at < bytes.len() {
            let (marks, used) = s.feed_until_graphics(&bytes[at..], t);
            at += used;
            for m in marks {
                if let Mark::Tag { kinds, .. } = m {
                    // Without its number, which the tests do not care about.
                    out.push((at, kinds.split_once(':').unwrap().1.to_string()));
                }
            }
        }
        out
    }

    #[test]
    fn a_mark_tags_the_next_printed_character() {
        let mut s = Scanner::default();
        let b = b"\x1b]133;D;2\x07\x1b]133;A\x07\r\n$ ls\x1b]133;C\x07\r\nfile";
        let found = tags(&mut s, b);
        let first = b.iter().position(|c| *c == b'$').unwrap();
        let out = b.iter().rposition(|c| *c == b'f').unwrap();
        assert_eq!(found, vec![(first, "D2.A".into()), (out, "C".into())]);
    }

    #[test]
    fn a_b_carries_its_prompt_until_the_command_starts() {
        let mut s = Scanner::default();
        let b = b"\x1b]133;D;2\x07\x1b]133;A\x07$ \x1b]133;B\x07l\r$ \x1b]133;B\x07ls\r\n\
            \x1b]133;C\x07x\x1b]133;B\x07y\x1b]133;A\x07\x1b]133;B\x07$ ";
        let kinds: Vec<String> = tags(&mut s, b).into_iter().map(|(_, k)| k).collect();
        // Tag 1 is the prompt; each `B` in it carries it; after the `C`
        // a `B` carries nothing; an `A` and a `B` on one character are
        // their own prompt.
        assert_eq!(kinds, ["D2.A", "B^1.D2.A", "B^1.D2.A", "C", "B", "A.B"]);
    }

    #[test]
    fn a_tag_waits_out_escape_sequences() {
        let mut s = Scanner::default();
        // A colour, a charset and a title come between the mark and the
        // prompt: the tag goes on the `$`, never inside a sequence.
        let b = b"\x1b]133;A\x07\x1b[1;32m\x1b(B\x1b]0;title\x07$ ";
        let at = b.iter().position(|c| *c == b'$').unwrap();
        assert_eq!(tags(&mut s, b), vec![(at, "A".into())]);
        // Split anywhere, the same.
        let mut s = Scanner::default();
        let mut whole = Vec::new();
        let mut off = 0;
        for chunk in b.chunks(2) {
            for (i, k) in tags(&mut s, chunk) {
                whole.push((off + i, k));
            }
            off += chunk.len();
        }
        assert_eq!(whole, vec![(at, "A".into())]);
    }

    #[test]
    fn no_tag_inside_a_programs_own_link() {
        let mut s = Scanner::default();
        let b = b"\x1b]8;;https://x\x07\x1b]133;A\x07link\x1b]8;;\x07\x1b]133;A\x07$";
        let at = b.len() - 1;
        assert_eq!(
            tags(&mut s, b),
            vec![(at, "A".into())],
            "only after the link ends"
        );
    }

    #[test]
    fn a_command_start_carries_its_command_line_when_the_shell_says_it() {
        let t = Instant::now();
        let mut s = Scanner::default();
        assert_eq!(
            s.feed(
                b"\x1b]133;C;cmdline_url=git%20commit%20-m%20%22x%3By%22\x07",
                t
            ),
            vec![Mark::CommandStarted {
                command: Some("git commit -m \"x;y\"".into())
            }]
        );
        assert_eq!(
            s.feed(b"\x1b]133;C;cmdline=a; b\x07", t),
            vec![Mark::CommandStarted {
                command: Some("a; b".into())
            }]
        );
    }

    #[test]
    fn sequences_split_across_reads_are_followed() {
        let t = Instant::now();
        let mut s = Scanner::default();
        let whole = b"x\x1b]133;C\x07out\x1b]133;D;7\x1b\\";
        let mut marks = Vec::new();
        for chunk in whole.chunks(1) {
            marks.extend(s.feed(chunk, t));
        }
        assert_eq!(
            marks,
            vec![
                Mark::CommandStarted { command: None },
                Mark::CommandFinished {
                    exit: Some(7),
                    duration: Duration::ZERO
                }
            ]
        );
    }

    #[test]
    fn notifications_from_osc_9_and_777() {
        let t = Instant::now();
        let mut s = Scanner::default();
        assert_eq!(
            s.feed(
                b"\x1b]9;build done\x07\x1b]777;notify;make;all green\x1b\\",
                t
            ),
            vec![
                Mark::Notify {
                    title: String::new(),
                    body: "build done".into()
                },
                Mark::Notify {
                    title: "make".into(),
                    body: "all green".into()
                },
            ]
        );
        // ConEmu's progress bar is not a notification.
        assert!(s.feed(b"\x1b]9;4;1;50\x07", t).is_empty());
    }

    #[test]
    fn a_nested_ranma_asks_and_reports() {
        let t = Instant::now();
        let mut s = Scanner::default();
        let mut bytes = crate::nestbar::HELLO.as_bytes().to_vec();
        bytes.extend(b"\x1b]51377;report;{\"v\":1}\x07\x1b]51377;ranma;1\x07");
        bytes.extend(crate::nestbar::PASTE_IMAGE.as_bytes());
        bytes.extend(crate::nestbar::open_here_osc("/tmp/a;b\x07.png"));
        bytes.extend(b"\x1b]51377;open-here;zz\x07");
        bytes.extend(crate::nestbar::download_here_osc("/srv/log 1.txt"));
        bytes.extend(b"\x1b]51377;download-here;\x07");
        bytes.extend(crate::nestbar::toasts_osc(&[]));
        bytes.extend(crate::nestbar::terminals_osc(&["a1".into()]));
        assert_eq!(
            s.feed(&bytes, t),
            vec![
                Mark::RanmaHello,
                Mark::RanmaReport("{\"v\":1}".into()),
                Mark::RanmaPasteImage,
                Mark::RanmaOpenHere("/tmp/a;b\x07.png".into()),
                Mark::RanmaDownloadHere("/srv/log 1.txt".into()),
                Mark::RanmaToasts("[]".into()),
                Mark::RanmaTerminals("[\"a1\"]".into()),
            ]
        );
    }

    #[test]
    fn other_sequences_and_floods_pass_untouched() {
        let t = Instant::now();
        let mut s = Scanner::default();
        // A title, colours, a CSI, and an OSC far too long: nothing, no state kept.
        assert!(s.feed(b"\x1b]0;title\x07\x1b[31mred\x1b[0m", t).is_empty());
        let mut long = b"\x1b]9;".to_vec();
        long.extend(std::iter::repeat_n(b'a', MAX * 2));
        long.extend(b"\x07\x1b]9;after\x07");
        assert_eq!(
            s.feed(&long, t),
            vec![Mark::Notify {
                title: String::new(),
                body: "after".into()
            }]
        );
        assert!(s.payload.capacity() <= MAX * 2);
    }

    #[test]
    fn osc_7_says_where_the_shell_is() {
        let mut s = Scanner::default();
        let t = Instant::now();
        assert_eq!(
            s.feed(b"\x1b]7;file://box/home/me/my%20dir\x07", t),
            vec![Mark::Cwd {
                host: "box".into(),
                path: "/home/me/my dir".into()
            }]
        );
        assert_eq!(
            s.feed(b"\x1b]7;file:///tmp\x1b\\", t),
            vec![Mark::Cwd {
                host: String::new(),
                path: "/tmp".into()
            }]
        );
        assert!(
            s.feed(b"\x1b]7;http://x/y\x07\x1b]7;file://nohost\x07", t)
                .is_empty()
        );
    }

    #[test]
    fn a_graphics_command_is_caught_whole_across_reads() {
        let mut s = Scanner::default();
        let now = Instant::now();
        assert!(s.feed(b"x\x1b_Ga=t,i=1;AAA", now).is_empty());
        assert!(s.feed(b"ABBB\x1b", now).is_empty());
        assert_eq!(
            s.feed(b"\\y", now),
            vec![Mark::Graphics(b"Ga=t,i=1;AAAABBB".to_vec())]
        );
        // Another APC is not ours; an OSC after it still is.
        assert!(s.feed(b"\x1b_Xfoo\x1b\\", now).is_empty());
        assert_eq!(
            s.feed(b"\x1b]9;hi\x07", now),
            vec![Mark::Notify {
                title: String::new(),
                body: "hi".into()
            }]
        );
    }
}
