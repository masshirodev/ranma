//! Answering queries from the socket: `ranma open`, `panes`, `send`,
//! `capture` and `wait` (see `ipc`). Each gets a reply on its own channel; the
//! connection's thread is waiting on it.

use std::sync::mpsc::Sender;

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};

use super::{App, SCRATCHPAD, chord_bytes};
use crate::input;
use crate::ipc::{PaneInfo, PaneOp, Query, SendInput};
use crate::layout::PaneId;
use crate::luapane::{PaneEntry, PaneRequest};
use crate::workspace::Workspace;

pub type Reply = Sender<Result<String, String>>;

/// How many ended panes' exit statuses `wait` remembers.
const ENDED_KEPT: usize = 64;

impl App {
    pub(super) fn answer(&mut self, q: Query, reply: Reply) {
        let result = match q {
            Query::Open(spec) => self.open_spec(spec).map(|id| format!("{id}\n")),
            Query::Panes => serde_json::to_string(&self.pane_infos())
                .map(|j| j + "\n")
                .map_err(|e| e.to_string()),
            Query::Send { pane, input } => self.send_input(pane, &input).map(|_| String::new()),
            Query::Capture { pane, history } => self.capture(pane, history),
            Query::Pane { pane, op } => self.pane_op(pane, op).map(|_| String::new()),
            Query::Lua(src) => self.eval_lua(&src),
            Query::Health => Ok(self.health()),
            Query::DumpLayout(name) => self.dump_layout(name.as_deref()),
            Query::Wait { pane } => {
                if self.panes.contains_key(&pane) && !self.dead.contains_key(&pane) {
                    self.waiters.entry(pane).or_default().push(reply);
                    return;
                }
                // Ids are never reused: one below the next is a pane that has
                // already ended, which a script racing its own pane will ask about.
                if self.dead.contains_key(&pane) || (pane > 0 && pane < self.next_id) {
                    Ok(self.ended_status(pane))
                } else {
                    Err(no_pane(pane))
                }
            }
        };
        let _ = reply.send(result);
    }

    /// A pane is gone: whoever waits on it gets its exit status, and it is
    /// kept a while for whoever asks too late.
    pub(super) fn pane_ended(&mut self, id: PaneId) {
        let reported = self.dead.remove(&id).is_some();
        self.cwds.remove(&id);
        self.alt_screens.remove(&id);
        self.activity.remove(&id);
        self.silence.remove(&id);
        self.pipes.remove(&id);
        let gone = self.graphics.forget(id);
        self.graphics_out.extend(gone);
        self.badges.remove(&id);
        self.forget_watches(id);
        if self.tooltip.as_ref().is_some_and(|(t, _)| t.pane == id) {
            self.tooltip = None;
        }
        crate::luapane::forget(&self.config.lua, id);
        if !reported {
            self.process_ended(id);
        }
        self.exit_codes.remove(&id);
    }

    /// A pane's program is gone: its status is kept for `wait` and given to
    /// whoever waits on it. With `remain_on_exit` that happens while the
    /// pane stays; without, as it closes.
    pub(super) fn process_ended(&mut self, id: PaneId) {
        let code = self.exit_codes.get(&id).copied();
        self.ended.push_back((id, code));
        if self.ended.len() > ENDED_KEPT {
            self.ended.pop_front();
        }
        let status = self.ended_status(id);
        for w in self.waiters.remove(&id).unwrap_or_default() {
            let _ = w.send(Ok(status.clone()));
        }
    }

    /// What `wait` answers for a pane that has ended: its exit status, or
    /// nothing when it had none or ended too long ago to remember.
    fn ended_status(&self, id: PaneId) -> String {
        self.ended
            .iter()
            .find(|(p, _)| *p == id)
            .and_then(|(_, c)| *c)
            .map(|c| format!("{c}\n"))
            .unwrap_or_default()
    }

    /// The session and workspace holding a pane, shown or not.
    fn place_of(&self, id: PaneId) -> Option<(String, u8, &Workspace)> {
        if self.scratch.contains(id) {
            return Some((self.session_name().to_string(), SCRATCHPAD, &self.scratch));
        }
        if let Some((n, ws)) = self.workspaces.iter().find(|(_, ws)| ws.contains(id)) {
            return Some((self.session_name().to_string(), *n, ws));
        }
        let (si, n) = self.locate_hidden(id)?;
        let s = &self.sessions[si];
        Some((s.name.clone(), n, s.workspaces.get(&n)?))
    }

    pub(super) fn pane_infos(&self) -> Vec<PaneInfo> {
        let mut ids: Vec<PaneId> = self.panes.keys().copied().collect();
        ids.sort_unstable();
        ids.into_iter()
            .filter_map(|id| {
                let p = self.panes.get(&id)?;
                let (session, workspace, ws) = self.place_of(id)?;
                let shown = session == self.session_name()
                    && if workspace == SCRATCHPAD {
                        self.scratch_shown
                    } else {
                        !self.scratch_shown && workspace == self.current
                    };
                Some(PaneInfo {
                    id,
                    session,
                    workspace,
                    focused: ws.focused == Some(id),
                    visible: self.visible.contains(&id),
                    floating: ws.is_floating(id),
                    title: p.label().to_string(),
                    program: p.program(),
                    cwd: p.cwd(),
                    pid: p.pid,
                    cols: p.size.cols,
                    rows: p.size.rows,
                    workspace_name: ws.name.clone(),
                    workspace_shown: shown,
                })
            })
            .collect()
    }

    /// `ranma lua`: run as a bind runs, with the same budget, and what it
    /// returned shown. A failure is the answer's error, not a toast.
    fn eval_lua(&mut self, src: &str) -> Result<String, String> {
        let mut failure = None;
        let shown = self.call_lua(|lua| {
            crate::devtools::eval(lua, src).inspect_err(|e| failure = Some(e.to_string()))
        });
        match (shown, failure) {
            (Some(text), _) => Ok(if text.is_empty() { text } else { text + "\n" }),
            (None, Some(e)) => {
                // call_lua put the error in the bar as well; the caller has it.
                self.status = None;
                Err(e)
            }
            (None, None) => Err("lua: no result".into()),
        }
    }

    /// `ranma health`: what loaded, what listens and what runs.
    pub(super) fn health(&self) -> String {
        use std::fmt::Write;
        let c = &self.config;
        let mut out = String::new();
        match &c.source {
            Some(p) => writeln!(out, "config   {}", p.display()),
            None => writeln!(out, "config   built-in defaults only"),
        }
        .unwrap();
        writeln!(out, "hako     {}", crate::hako::describe(&c.hako)).unwrap();
        if let Some(p) = crate::journal::path() {
            writeln!(out, "log      {} (ranma logs)", p.display()).unwrap();
        }
        if c.plugins.is_empty() {
            writeln!(out, "plugins  none").unwrap();
        }
        for p in &c.plugins {
            let ms = p.took.as_secs_f64() * 1000.0;
            match &p.error {
                None => writeln!(out, "plugin   ok     {ms:6.1} ms  {}", p.path.display()),
                Some(e) => writeln!(
                    out,
                    "plugin   FAILED {ms:6.1} ms  {}: {}",
                    p.path.display(),
                    e.lines().next().unwrap_or("")
                ),
            }
            .unwrap();
        }
        let mut hooks: Vec<(&str, usize)> =
            c.hooks.iter().map(|(e, v)| (e.name(), v.len())).collect();
        hooks.sort();
        let list = |v: Vec<String>| {
            if v.is_empty() {
                "none".to_string()
            } else {
                v.join(", ")
            }
        };
        writeln!(
            out,
            "hooks    {}",
            list(hooks.iter().map(|(n, k)| format!("{n} {k}")).collect())
        )
        .unwrap();
        writeln!(
            out,
            "events   {}",
            list(
                c.user_hooks()
                    .iter()
                    .map(|(n, k)| format!("user:{n} {k}"))
                    .collect()
            )
        )
        .unwrap();
        writeln!(out, "timers   {}", c.jobs.timer_count()).unwrap();
        writeln!(out, "jobs     {} running", c.jobs.running_count()).unwrap();
        out
    }

    /// Every pane as Lua's pane handles see it. Cheap: nothing read from
    /// /proc, since this runs before every call into Lua.
    pub(super) fn lua_panes(&self) -> Vec<PaneEntry> {
        let mut ids: Vec<PaneId> = self.panes.keys().copied().collect();
        ids.sort_unstable();
        ids.into_iter()
            .filter_map(|id| {
                let p = self.panes.get(&id)?;
                let (session, workspace, ws) = self.place_of(id)?;
                Some(PaneEntry {
                    session,
                    workspace,
                    workspace_name: ws.name.clone(),
                    focused: ws.focused == Some(id),
                    visible: self.visible.contains(&id),
                    floating: ws.is_floating(id),
                    title: p.label().to_string(),
                    cols: p.size.cols,
                    rows: p.size.rows,
                    input_waiting: Some(p.input_waiting.clone()),
                    index: self.pane_index(id),
                    zoomed: self.is_zoomed(id),
                    synced: self.is_synced(id),
                    urgent: self.is_urgent(id),
                    ..PaneEntry::new(id, p.pid, &p.term)
                })
            })
            .collect()
    }

    /// What a Lua pane handle asked for (`crate::luapane`).
    pub(super) fn pane_request(&mut self, id: PaneId, req: PaneRequest) -> Result<(), String> {
        match req {
            PaneRequest::Focus => self.pane_op(id, PaneOp::Focus),
            PaneRequest::Close => self.pane_op(id, PaneOp::Close),
            PaneRequest::Rename(name) => self.pane_op(id, PaneOp::Rename(name)),
            PaneRequest::Send(input) => self.send_input(id, &input),
            PaneRequest::ScrollTo(line) => {
                let p = self.panes.get(&id).ok_or_else(|| no_pane(id))?;
                let mut term = p.term.lock();
                let rows = term.screen_lines() as i32;
                // A line above the screen lands in the middle of the view; one
                // on the screen needs no scrolling.
                let want = if line < 0 { rows / 2 - line } else { 0 };
                let history = term.grid().history_size() as i32;
                let now = term.grid().display_offset() as i32;
                term.scroll_display(Scroll::Delta(want.clamp(0, history) - now));
                self.dirty = true;
                Ok(())
            }
            PaneRequest::Watch(wid, pattern, f) => self.add_watch(wid, id, &pattern, f.0),
            PaneRequest::Style(table) => {
                if !self.panes.contains_key(&id) {
                    return Err(no_pane(id));
                }
                match table {
                    Some(t) => self.style_pane(id, t),
                    None => {
                        self.pane_looks.remove(&id);
                    }
                }
                self.dirty = true;
                Ok(())
            }
            PaneRequest::Badge(owner, badge) => {
                if !self.panes.contains_key(&id) {
                    return Err(no_pane(id));
                }
                if !self.badge_owners.contains(&owner) {
                    self.badge_owners.push(owner.clone());
                }
                let list = self.badges.entry(id).or_default();
                list.retain(|(o, _)| *o != owner);
                if let Some(b) = badge {
                    list.push((owner, b));
                }
                if list.is_empty() {
                    self.badges.remove(&id);
                }
                self.dirty = true;
                Ok(())
            }
            PaneRequest::CopyMode { line, col } => {
                self.pane_op(id, PaneOp::Focus)?;
                self.enter_copy_mode(None);
                let p = self.panes.get(&id).ok_or_else(|| no_pane(id))?;
                let mut term = p.term.lock();
                let (top, bottom) = crate::panetext::line_range(&term);
                let col = col.min(term.columns().saturating_sub(1));
                term.vi_goto_point(Point::new(Line(line.clamp(top, bottom)), Column(col)));
                self.dirty = true;
                Ok(())
            }
        }
    }

    pub(super) fn pane_op(&mut self, id: PaneId, op: PaneOp) -> Result<(), String> {
        if !self.panes.contains_key(&id) {
            return Err(no_pane(id));
        }
        match op {
            PaneOp::Close => self.close_pane(id),
            PaneOp::Rename(name) => self.rename_pane(id, &name),
            PaneOp::Focus => {
                if let Some((si, _)) = self.locate_hidden(id) {
                    self.switch_session(si);
                }
                match self.locate(id) {
                    Some(SCRATCHPAD) => self.scratch_shown = true,
                    Some(n) => self.switch_workspace(n),
                    None => return Err(no_pane(id)),
                }
                self.focus(id);
                self.relayout();
            }
            PaneOp::Respawn { command, cwd, env } => {
                self.respawn(id, command.as_deref(), cwd, &env)?
            }
        }
        Ok(())
    }

    /// Replace a pane's process, keeping the pane: its place, size, id and
    /// name. The old process is hung up as its PTY closes; its events are
    /// muted first, so its exit does not close the pane it used to be in.
    pub(super) fn respawn(
        &mut self,
        id: PaneId,
        command: Option<&str>,
        cwd: Option<std::path::PathBuf>,
        env: &[(String, String)],
    ) -> Result<(), String> {
        let old = self.panes.get(&id).ok_or_else(|| no_pane(id))?;
        let size = old.size;
        let cwd = cwd.or_else(|| old.cwd());
        let name = old.name.clone();
        let s = &self.config.settings;
        let opts = crate::pane::SpawnOptions {
            shell: s.shell.as_deref(),
            command,
            scrollback_lines: s.scrollback_lines,
            cwd,
            env,
        };
        let mut new = crate::pane::Pane::spawn(id, size, &opts, self.tx.clone())
            .map_err(|e| format!("respawning pane {id}: {e:#}"))?;
        new.name = name;
        // A pane piping goes on piping: the sink is the pane's, not the process's.
        new.pipe(old.pipe_sender());
        if let Some(old) = self.panes.insert(id, new) {
            old.retire();
        }
        self.exit_codes.remove(&id);
        self.dead.remove(&id);
        self.reports.remove(&id);
        self.rules_applied.retain(|(p, _)| *p != id);
        if let Some(cmd) = command {
            self.apply_command_rules(id, cmd, false);
        }
        self.dirty = true;
        Ok(())
    }

    /// Input for a pane as if typed there. A newline in text is Enter (`\r`),
    /// which is what a terminal sends for the key.
    pub(super) fn send_input(&mut self, id: PaneId, input: &SendInput) -> Result<(), String> {
        let p = self.panes.get(&id).ok_or_else(|| no_pane(id))?;
        let modes = p.modes();
        let bytes = match input {
            SendInput::Text(t) => t.replace("\r\n", "\r").replace('\n', "\r").into_bytes(),
            SendInput::Paste(t) => input::encode_paste(t, modes),
            SendInput::Keys(keys) => {
                let mut out = Vec::new();
                for k in keys {
                    out.extend(
                        chord_bytes(*k, modes)
                            .ok_or_else(|| format!("`{k}` has no bytes to send"))?,
                    );
                }
                out
            }
        };
        p.scroll_to_bottom();
        p.write(bytes);
        Ok(())
    }

    /// A pane's text, `history` lines of scrollback and then the screen. Each
    /// row is trimmed on the right, and blank rows at the end are left out.
    pub(super) fn capture(&self, id: PaneId, history: usize) -> Result<String, String> {
        let p = self.panes.get(&id).ok_or_else(|| no_pane(id))?;
        let term = p.term.lock();
        let hist = term.grid().history_size().min(history) as i32;
        let rows = term.screen_lines() as i32;
        let mut lines = crate::panetext::lines(&term, -hist, rows - 1);
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        let mut out = lines.join("\n");
        out.push('\n');
        Ok(out)
    }
}

fn no_pane(id: PaneId) -> String {
    format!("no pane {id} (see `ranma panes`)")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let config = crate::config::load_from(None, None, None).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        App::new(config, tx, 80, 24)
    }

    fn ask(a: &mut App, q: Query) -> Result<String, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        a.answer(q, tx);
        rx.try_recv().expect("answered at once")
    }

    #[test]
    fn wait_on_a_pane_that_already_ended_answers_its_status() {
        let mut a = app();
        a.next_id = 5;
        a.exit_codes.insert(3, 7);
        a.pane_ended(3);
        assert_eq!(ask(&mut a, Query::Wait { pane: 3 }), Ok("7\n".into()));
        // Ended, status unknown (closed by ranma, or long forgotten).
        assert_eq!(ask(&mut a, Query::Wait { pane: 2 }), Ok(String::new()));
        // Never existed.
        assert!(ask(&mut a, Query::Wait { pane: 9 }).is_err());
        assert!(ask(&mut a, Query::Wait { pane: 0 }).is_err());
    }

    #[test]
    fn waiters_hear_when_their_pane_ends() {
        let mut a = app();
        let (tx, rx) = std::sync::mpsc::channel();
        a.waiters.entry(4).or_default().push(tx);
        a.exit_codes.insert(4, 0);
        a.pane_ended(4);
        assert_eq!(rx.try_recv(), Ok(Ok("0\n".into())));
    }

    /// Poll `f` until it holds, for a pane's output that arrives on its own
    /// thread; false after five seconds.
    fn eventually(mut f: impl FnMut() -> bool) -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        f()
    }

    fn infos(a: &mut App) -> Vec<PaneInfo> {
        serde_json::from_str(&ask(a, Query::Panes).unwrap()).unwrap()
    }

    fn open(a: &mut App, spec: crate::ipc::OpenSpec) -> PaneId {
        ask(a, Query::Open(spec)).unwrap().trim().parse().unwrap()
    }

    /// What `ranma open`, `panes`, `send`, `capture` and `pane` do, on
    /// panes with real processes behind them.
    #[test]
    fn a_real_pane_is_opened_listed_typed_into_captured_and_closed() {
        let config = crate::config::load_from(None, None, None).unwrap();
        // Held: the panes' threads send their events here.
        let (tx, _events) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.layouts_dir = None;
        let cat = open(
            &mut a,
            crate::ipc::OpenSpec {
                command: Some("cat".into()),
                name: Some("echo".into()),
                ..Default::default()
            },
        );
        let list = infos(&mut a);
        assert_eq!(list.len(), 1);
        let i = &list[0];
        assert_eq!((i.id, i.workspace, i.title.as_str()), (cat, 1, "echo"));
        assert!(i.focused && i.workspace_shown && !i.floating, "{i:?}");
        assert!(i.pid > 0 && i.cols > 0 && i.rows > 0, "{i:?}");

        // Typed text: the newline is Enter, so the tty echoes it and cat
        // answers it.
        let typed = ask(
            &mut a,
            Query::Send {
                pane: cat,
                input: SendInput::Text("hello\n".into()),
            },
        );
        assert_eq!(typed, Ok(String::new()));
        let capture = |a: &mut App| {
            ask(
                a,
                Query::Capture {
                    pane: cat,
                    history: 0,
                },
            )
            .unwrap()
        };
        assert!(
            eventually(|| capture(&mut a) == "hello\nhello\n"),
            "{:?}",
            capture(&mut a)
        );
        // Keys go as their bytes: ^D ends cat's input, and it exits.
        let keys = SendInput::Keys(vec!["ctrl+d".parse().unwrap()]);
        assert_eq!(
            ask(
                &mut a,
                Query::Send {
                    pane: cat,
                    input: keys
                }
            ),
            Ok(String::new())
        );

        // A second pane, beside it; renamed, focused back, respawned.
        let sh = open(
            &mut a,
            crate::ipc::OpenSpec {
                command: Some("printf one; exec cat".into()),
                beside: Some((cat, crate::action::Dir::Right)),
                ..Default::default()
            },
        );
        assert_ne!(sh, cat);
        let rename = PaneOp::Rename("two".into());
        assert_eq!(
            ask(
                &mut a,
                Query::Pane {
                    pane: sh,
                    op: rename
                }
            ),
            Ok(String::new())
        );
        let focus = PaneOp::Focus;
        assert_eq!(
            ask(
                &mut a,
                Query::Pane {
                    pane: cat,
                    op: focus
                }
            ),
            Ok(String::new())
        );
        let list = infos(&mut a);
        let by_id = |id: PaneId| list.iter().find(|p| p.id == id).unwrap().clone();
        assert_eq!(by_id(sh).title, "two");
        assert!(by_id(cat).focused && !by_id(sh).focused);
        let shot = |a: &mut App| {
            ask(
                a,
                Query::Capture {
                    pane: sh,
                    history: 0,
                },
            )
            .unwrap()
        };
        assert!(
            eventually(|| shot(&mut a).contains("one")),
            "{:?}",
            shot(&mut a)
        );
        let respawn = PaneOp::Respawn {
            command: Some("printf two; exec cat".into()),
            cwd: None,
            env: vec![("RANMA_TEST_VAR".into(), "x".into())],
        };
        assert_eq!(
            ask(
                &mut a,
                Query::Pane {
                    pane: sh,
                    op: respawn
                }
            ),
            Ok(String::new())
        );
        assert!(
            eventually(|| shot(&mut a).starts_with("two")),
            "a fresh process on a fresh screen: {:?}",
            shot(&mut a)
        );
        assert_eq!(by_id(sh).title, "two", "the name stays");
        assert_eq!(
            infos(&mut a).iter().find(|p| p.id == sh).unwrap().title,
            "two"
        );

        // The shown workspace as a layout call, named after it.
        let l = ask(&mut a, Query::DumpLayout(None)).unwrap();
        assert!(l.contains("workspace-1"), "{l}");

        // Closed: gone from the list, and every query on it says so.
        let close = PaneOp::Close;
        assert_eq!(
            ask(
                &mut a,
                Query::Pane {
                    pane: sh,
                    op: close
                }
            ),
            Ok(String::new())
        );
        assert!(infos(&mut a).iter().all(|p| p.id != sh));
        for q in [
            Query::Capture {
                pane: sh,
                history: 0,
            },
            Query::Send {
                pane: sh,
                input: SendInput::Text("x".into()),
            },
            Query::Pane {
                pane: sh,
                op: PaneOp::Focus,
            },
        ] {
            let e = ask(&mut a, q).unwrap_err();
            assert!(e.starts_with(&format!("no pane {sh}")), "{e}");
        }
    }

    #[test]
    fn lua_and_health_answer_on_the_socket() {
        let mut a = app();
        assert_eq!(ask(&mut a, Query::Lua("1 + 1".into())), Ok("2\n".into()));
        assert_eq!(
            ask(&mut a, Query::Lua("local x = 1".into())),
            Ok(String::new())
        );
        let e = ask(&mut a, Query::Lua("error('nope')".into())).unwrap_err();
        assert!(e.contains("nope"), "{e}");
        assert!(a.status.is_none(), "the asker has the error, not the bar");
        let h = ask(&mut a, Query::Health).unwrap();
        assert!(h.starts_with("config   built-in defaults only\n"), "{h}");
        for line in [
            "\nhooks    ",
            "\nevents   none\n",
            "\ntimers   ",
            "\njobs     0 running\n",
        ] {
            assert!(h.contains(line), "{line:?} in\n{h}");
        }
        // Nothing tiled, nothing to save; a layout nobody declared.
        let e = ask(&mut a, Query::DumpLayout(None)).unwrap_err();
        assert!(e.contains("no tiled panes"), "{e}");
        assert!(ask(&mut a, Query::DumpLayout(Some("no-such".into()))).is_err());
    }
}
