//! A server's snapshot of itself, and bringing the last one back after a
//! reboot (DESIGN.md, "Layouts", the snapshot part). The format and the files
//! are `crate::restore`; this captures panes and respawns them.

use super::layouts::{Typing, start_dir, typed};
use super::*;
use crate::layouts::Spec;
use crate::picker::{Kind, Picker};
use crate::restore::{self, Float};

/// How long after something happens the snapshot is written: activity
/// coalesces into one write, and nothing is written while idle.
pub(super) const SNAPSHOT_AFTER: Duration = Duration::from_secs(5);

/// How soon after a key a pane's end counts as its user closing it: `exit`,
/// Ctrl-D, `q` in a program that was the pane's own.
pub(super) const BY_HAND: Duration = Duration::from_secs(3);

/// Input that means someone is at a terminal: what lets a pane's end shrink
/// the snapshot. Not a resize or a focus report, which terminals send on
/// their own, nor the pointer passing over.
pub(super) fn is_typing(ev: &Event) -> bool {
    match ev {
        Event::Key(k) => k.kind != KeyEventKind::Release,
        Event::Paste(_) => true,
        Event::Mouse(m) => matches!(
            m.kind,
            MouseEventKind::Down(_) | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ),
        _ => false,
    }
}

/// Where this server's snapshots go, and what was last written there.
pub(super) struct Snapshots {
    pub(super) dir: std::path::PathBuf,
    pub(super) name: String,
    last_text: Option<String>,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl App {
    /// Start keeping snapshots as the server `name`. A fresh server (not one
    /// taking a new build in place) first sets its name's last snapshot aside
    /// and offers it.
    pub fn start_snapshots(&mut self, name: &str, fresh: bool) {
        if self.config.settings.restore == config::RestoreMode::Off
            || !crate::layouts::valid_name(name)
        {
            return;
        }
        let Some(dir) = restore::dir() else {
            return;
        };
        self.start_snapshots_in(dir, name, fresh);
    }

    pub(super) fn start_snapshots_in(&mut self, dir: std::path::PathBuf, name: &str, fresh: bool) {
        if fresh {
            match restore::set_aside(&dir, name) {
                Ok(Some(snap)) => self.offer_restore(snap),
                Ok(None) => {}
                Err(e) => self.status = Some(format!("restore: {e:#}")),
            }
        }
        self.snapshots = Some(Snapshots {
            dir,
            name: name.to_string(),
            last_text: None,
        });
    }

    fn offer_restore(&mut self, snap: restore::Server) {
        let message = format!(
            "{}.  Enter: restore and run the commands · w: restore, commands waiting on the prompt · Esc: not now",
            snap.summary(now_secs())
        );
        self.picker = Some(Picker::question(
            Kind::ConfirmRestore,
            "bring back the last session?",
            message,
        ));
        self.restore_offer = Some(snap);
        self.dirty = true;
    }

    /// The question's answer: `run` types each command and Enter. The
    /// question took every key while it was open, so the shells there are
    /// the fresh server's own, nobody has used them, and they start again
    /// in the snapshot's places rather than keep theirs.
    pub(super) fn accept_restore(&mut self, run: bool) {
        if let Some(snap) = self.restore_offer.take() {
            let shell = self.shell_name();
            self.restore_into = self
                .panes
                .iter()
                .filter(|(_, p)| p.foreground_command(&shell).is_none())
                .map(|(id, _)| *id)
                .collect();
            self.restore_from(&snap, run);
            self.restore_into.clear();
        }
    }

    /// A pane already there, started again in `cwd` with `command` typed.
    pub(super) fn refill(
        &mut self,
        id: PaneId,
        cwd: Option<&str>,
        command: Option<&str>,
        typing: Typing,
    ) -> Result<(), String> {
        let dir = cwd.and_then(start_dir);
        self.respawn(id, None, dir, &[])?;
        if let (Some(cmd), Some(p)) = (command, self.panes.get(&id)) {
            p.write(typed(cmd, typing));
        }
        Ok(())
    }

    /// Someone typed: a pane ending now is theirs to close, and a snapshot
    /// held since one ended alone catches up.
    pub(super) fn someone_typed(&mut self, now: Instant) {
        self.last_typed = Some(now);
        if self.snapshot_held {
            self.snapshot_held = false;
            self.note_snapshot(now);
        }
    }

    /// A pane's program ended. With nobody typing just before, it is not its
    /// user closing it but the session going: a shutdown or a logout hangs
    /// up every shell, often before the server itself is told to end, and
    /// the server would have written itself empty and removed its snapshot
    /// on the way out. So the snapshot stays as it was until someone types.
    pub(super) fn pane_ended_alone(&mut self, now: Instant) {
        if self.snapshots.is_some()
            && self
                .last_typed
                .is_none_or(|t| now.saturating_duration_since(t) > BY_HAND)
        {
            self.snapshot_held = true;
        }
    }

    /// A quit someone asked for: `quit` answered `y`, `quit now`, and
    /// `ranma kill`, which sends `quit now`. Unlike a signal or a shutdown,
    /// what it ends is meant to end (card c517).
    pub(super) fn quit_on_purpose(&mut self) {
        self.quit = true;
        self.quit_forgets = true;
    }

    /// The last write done, a quit asked for moves the snapshot to
    /// `NAME.last.toml`: the next fresh server finds nothing to offer, and
    /// the `restore` action there still brings it back, which is what a
    /// quit by mistake needs.
    pub fn forget_snapshot_if_asked(&mut self) {
        if !self.quit_forgets {
            return;
        }
        if let Some(s) = &mut self.snapshots {
            let from = restore::current(&s.dir, &s.name);
            if from.exists() {
                let _ = std::fs::rename(&from, restore::last(&s.dir, &s.name));
            }
            s.last_text = None;
        }
    }

    /// SIGTERM, SIGHUP or SIGINT to the server: quit, which writes the
    /// snapshot, instead of dying with up to `SNAPSHOT_AFTER` of it unwritten.
    pub(super) fn terminate(&mut self, sig: i32) {
        crate::journal::info(format!("ending on signal {sig}"));
        self.quit = true;
    }

    /// The `restore` action: the snapshot set aside at this server's start.
    pub(super) fn restore_last(&mut self, run: bool) {
        self.dirty = true;
        let Some(s) = &self.snapshots else {
            self.status = Some(match self.config.settings.restore {
                config::RestoreMode::Off => {
                    "restore is off (ranma.set { restore = \"ask\" })".into()
                }
                config::RestoreMode::Ask => {
                    "no snapshots here: a server keeps them, not --standalone".into()
                }
            });
            return;
        };
        match restore::read(&restore::last(&s.dir, &s.name)) {
            Ok(Some(snap)) if snap.panes() > 0 => self.restore_from(&snap, run),
            Ok(_) => self.status = Some("nothing to restore".into()),
            Err(e) => self.status = Some(format!("restore: {e:#}")),
        }
    }

    fn restore_from(&mut self, snap: &restore::Server, run: bool) {
        let typing = if run { Typing::Run } else { Typing::Wait };
        let (opened, failed) = self.restore(snap, typing);
        self.status = Some(match failed {
            Some(e) => format!("restored {opened} panes; one failed to start: {e}"),
            None => format!(
                "restored {opened} pane{}{}",
                if opened == 1 { "" } else { "s" },
                if run {
                    ""
                } else {
                    ": Enter runs what is on each prompt"
                }
            ),
        });
        self.note_snapshot(Instant::now());
    }

    /// Bring a snapshot back: sessions and workspaces by name and number,
    /// filled as `load_layout` fills one, so panes already there take places
    /// in it. Ends where the snapshot was looking.
    pub(super) fn restore(
        &mut self,
        snap: &restore::Server,
        typing: Typing,
    ) -> (usize, Option<String>) {
        let mut opened = 0;
        let mut failed = None;
        let mut note = |r: (usize, Option<String>)| {
            opened += r.0;
            if failed.is_none() {
                failed = r.1;
            }
        };
        self.exit_copy_mode();
        self.scratch_shown = false;
        for s in &snap.sessions {
            let i = match self.sessions.iter().position(|x| x.name == s.name) {
                Some(i) => i,
                None => {
                    // An empty slot: switching to it gives it workspace 1.
                    self.sessions.push(Session {
                        name: s.name.clone(),
                        ..Session::default()
                    });
                    self.sessions.len() - 1
                }
            };
            if let Some(a) = s.accent.as_deref().and_then(|a| a.parse().ok()) {
                self.sessions[i].accent = Some(a);
            }
            self.switch_session(i);
            for w in &s.workspaces {
                self.switch_workspace(w.n);
                if let Some(name) = &w.name {
                    self.active_mut().name = Some(name.clone());
                }
                // Before the spec, so a strip is loaded into a strip.
                self.active_mut().layout = w.workspace_layout;
                if let Some(spec) = &w.layout {
                    note(self.apply_spec(spec, typing));
                }
                for f in &w.floats {
                    note(self.spawn_float(f, typing));
                }
                if let Some(id) = w.focus.and_then(|k| self.active().panes().get(k).copied()) {
                    self.focus(id);
                }
                self.relayout();
            }
            self.switch_workspace(s.current);
        }
        if !snap.scratchpad.is_empty() {
            self.scratch_shown = true;
            for f in &snap.scratchpad {
                note(self.spawn_float(f, typing));
            }
            self.scratch_shown = false;
        }
        if let Some(i) = self.sessions.iter().position(|x| x.name == snap.active) {
            self.switch_session(i);
        }
        self.tidy();
        self.relayout();
        (opened, failed)
    }

    /// A float from a snapshot, on the shown layer, at its share of the area.
    fn spawn_float(&mut self, f: &Float, typing: Typing) -> (usize, Option<String>) {
        let area = self.workspace_area();
        let at = |frac: f32, len: u16| (frac.clamp(0.0, 1.0) * len as f32).round() as u16;
        let r = Rect::new(
            area.x + at(f.x, area.w),
            area.y + at(f.y, area.h),
            at(f.w, area.w).max(10),
            at(f.h, area.h).max(4),
        )
        .clamp_into(area);
        let id = self.next_id;
        self.next_id += 1;
        self.active_mut().floating.push((id, r));
        match self.spawn_into(id, f.cwd.as_deref(), f.command.as_deref(), typing) {
            Ok(()) => (1, None),
            Err(e) => {
                self.active_mut().take(id);
                (0, Some(e))
            }
        }
    }

    /// Something happened that the snapshot may not have yet: write it once
    /// `SNAPSHOT_AFTER` has passed. Only events call this, never the timer.
    pub(super) fn note_snapshot(&mut self, now: Instant) {
        if self.snapshots.is_some() && self.snapshot_due.is_none() {
            self.snapshot_due = Some(now + SNAPSHOT_AFTER);
        }
    }

    /// Write the snapshot if it changed; an empty server removes its own,
    /// unless its panes ended with nobody typing (`pane_ended_alone`).
    pub fn write_snapshot(&mut self) {
        self.snapshot_due = None;
        if self.snapshot_held {
            return;
        }
        let snap = self.server_snapshot();
        let Some(s) = &mut self.snapshots else {
            return;
        };
        let path = restore::current(&s.dir, &s.name);
        if snap.panes() == 0 {
            let _ = std::fs::remove_file(&path);
            s.last_text = None;
            return;
        }
        // The time is left out of the comparison: only a change is written.
        let text = match restore::render(&restore::Server {
            saved: 0,
            ..snap.clone()
        }) {
            Ok(t) => t,
            Err(_) => return,
        };
        if s.last_text.as_deref() == Some(text.as_str()) {
            return;
        }
        if let Ok(full) = restore::render(&snap)
            && restore::write(&path, &full).is_ok()
        {
            s.last_text = Some(text);
        }
    }

    /// Everything a restore would need, as it is now.
    pub(super) fn server_snapshot(&self) -> restore::Server {
        let about = self.pane_about();
        let area = self.workspace_area();
        let float = |(id, r): &(PaneId, Rect)| {
            let (cwd, command) = about(*id);
            let frac = |v: u16, origin: u16, len: u16| {
                ((v.saturating_sub(origin)) as f32 / len.max(1) as f32 * 1000.0).round() / 1000.0
            };
            Float {
                x: frac(r.x, area.x, area.w),
                y: frac(r.y, area.y, area.h),
                w: frac(r.w, 0, area.w),
                h: frac(r.h, 0, area.h),
                cwd,
                command,
            }
        };
        let workspace = |n: u8, ws: &Workspace| -> Option<restore::Workspace> {
            if ws.is_empty() && ws.name.is_none() {
                return None;
            }
            Some(restore::Workspace {
                n,
                name: ws.name.clone(),
                focus: ws
                    .focused
                    .and_then(|f| ws.panes().iter().position(|p| *p == f)),
                // A strip is saved as one, as save_layout does, so its
                // columns come back with their widths.
                layout: ws.tree.root.as_ref().map(|r| {
                    if ws.tree.is_strip() {
                        Spec::from_strip(r, &about)
                    } else {
                        Spec::from_node(r, &about)
                    }
                }),
                workspace_layout: ws.layout,
                floats: ws.floating.iter().map(float).collect(),
            })
        };
        let sessions = self
            .sessions
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let (map, current) = if i == self.active_session {
                    (&self.workspaces, self.current)
                } else {
                    (&s.workspaces, s.current)
                };
                restore::Session {
                    name: s.name.clone(),
                    current,
                    accent: s.accent.map(|c| c.to_string()),
                    workspaces: map.iter().filter_map(|(n, w)| workspace(*n, w)).collect(),
                }
            })
            .collect();
        restore::Server {
            version: restore::VERSION,
            saved: now_secs(),
            active: self.session_name().to_string(),
            sessions,
            scratchpad: self.scratch.floating.iter().map(float).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(tag: &str) -> (App, std::path::PathBuf) {
        let config = crate::config::load_from(None, None, None).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let a = App::new(config, tx, 120, 40);
        let dir = crate::scratch::dir(&format!("app-restore-{tag}"));
        std::fs::remove_dir(&dir).unwrap();
        (a, dir)
    }

    fn with_pane_in(a: &mut App, n: u8, id: PaneId) {
        let ws = a.workspaces.entry(n).or_default();
        ws.tree.insert(id, ws.focused, None, Placement::Dwindle);
        ws.focused = Some(id);
    }

    #[test]
    fn a_capture_holds_sessions_workspaces_and_floats() {
        let (mut a, _) = app("capture");
        with_pane_in(&mut a, 1, 1);
        with_pane_in(&mut a, 1, 2);
        a.workspaces.get_mut(&1).unwrap().focused = Some(1);
        a.workspaces.entry(3).or_default().name = Some("notes".into());
        let area = a.workspace_area();
        a.workspaces
            .get_mut(&1)
            .unwrap()
            .floating
            .push((3, Rect::new(area.x, area.y, area.w / 2, area.h / 2)));
        let snap = a.server_snapshot();
        assert_eq!(snap.version, restore::VERSION);
        assert_eq!(snap.active, a.session_name());
        let s = &snap.sessions[0];
        let ns: Vec<u8> = s.workspaces.iter().map(|w| w.n).collect();
        assert_eq!(
            ns,
            vec![1, 3],
            "an empty named workspace is kept, an empty one not"
        );
        let w1 = &s.workspaces[0];
        assert_eq!(w1.layout.as_ref().unwrap().panes().len(), 2);
        assert_eq!(w1.focus, Some(0));
        assert_eq!((w1.floats[0].x, w1.floats[0].w), (0.0, 0.5));
        assert_eq!(snap.panes(), 3);
    }

    #[test]
    fn a_capture_keeps_a_workspaces_own_layout_and_restores_its_strip() {
        let (mut a, _) = app("capture-layout");
        with_pane_in(&mut a, 1, 1);
        with_pane_in(&mut a, 1, 2);
        a.run_action("workspace_layout scrolling".parse().unwrap());
        let snap = a.server_snapshot();
        let w1 = &snap.sessions[0].workspaces[0];
        assert_eq!(w1.workspace_layout, Some(crate::config::Layout::Scrolling));
        assert!(
            w1.layout.as_ref().unwrap().scroll,
            "a strip is saved as one"
        );

        let (mut b, _) = app("capture-layout-into");
        with_pane_in(&mut b, 1, 1);
        b.restore(&snap, Typing::Wait);
        assert_eq!(b.active().layout, Some(crate::config::Layout::Scrolling));
        assert!(b.in_strip(), "the strip came back as one");
        assert_eq!(b.active().tree.columns().len(), 2);
    }

    #[test]
    fn snapshots_wait_for_activity_and_write_only_changes() {
        let (mut a, dir) = app("write");
        a.start_snapshots_in(dir.clone(), "1", true);
        assert!(a.picker.is_none(), "nothing to offer the first time");
        let t = Instant::now();
        a.note_snapshot(t);
        assert_eq!(a.snapshot_due, Some(t + SNAPSHOT_AFTER));
        a.note_snapshot(t + Duration::from_secs(1));
        assert_eq!(a.snapshot_due, Some(t + SNAPSHOT_AFTER), "coalesced");
        assert!(a.next_deadline().is_some_and(|d| d <= t + SNAPSHOT_AFTER));
        // Empty: nothing is written.
        a.write_snapshot();
        let path = restore::current(&dir, "1");
        assert!(!path.exists());
        with_pane_in(&mut a, 1, 1);
        a.write_snapshot();
        assert!(path.exists());
        let first = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        a.write_snapshot();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            first,
            "unchanged, not rewritten"
        );
        // A server that ends empty leaves nothing to offer.
        a.workspaces.get_mut(&1).unwrap().tree = Default::default();
        a.write_snapshot();
        assert!(!path.exists());
    }

    #[test]
    fn a_quit_asked_for_is_not_offered_back_but_restore_still_finds_it() {
        let (mut a, dir) = app("forget");
        with_pane_in(&mut a, 1, 1);
        a.start_snapshots_in(dir.clone(), "1", true);
        a.run_action(crate::action::Action::Quit { now: true });
        assert!(a.quit);
        a.write_snapshot();
        a.forget_snapshot_if_asked();
        assert!(!restore::current(&dir, "1").exists());
        assert!(restore::last(&dir, "1").exists());
        let (mut b, _) = app("forget-b");
        b.start_snapshots_in(dir.clone(), "1", true);
        assert!(b.picker.is_none(), "a quit asked for is not offered back");
        b.restore_last(false);
        assert_eq!(
            b.status.as_deref(),
            Some("restored 1 pane: Enter runs what is on each prompt")
        );

        // A signal is not asked for: the next server offers it.
        let (mut c, dir) = app("signal");
        with_pane_in(&mut c, 1, 1);
        c.start_snapshots_in(dir.clone(), "1", true);
        c.terminate(15);
        c.write_snapshot();
        c.forget_snapshot_if_asked();
        assert!(restore::current(&dir, "1").exists());
        let (mut d, _) = app("signal-b");
        d.start_snapshots_in(dir, "1", true);
        assert!(
            d.picker.is_some(),
            "a server ended by a signal is offered back"
        );
    }

    #[test]
    fn answering_quit_yes_forgets_too() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let (mut a, _) = app("forget-yes");
        with_pane_in(&mut a, 1, 1);
        a.run_action(crate::action::Action::Quit { now: false });
        a.picker_key(&KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(a.quit && a.quit_forgets);
    }

    #[test]
    fn a_fresh_server_offers_the_last_and_the_question_takes_three_answers() {
        let (mut a, dir) = app("offer");
        with_pane_in(&mut a, 1, 1);
        a.start_snapshots_in(dir.clone(), "1", false);
        a.write_snapshot();
        let (mut b, _) = app("offer-b");
        b.start_snapshots_in(dir.clone(), "1", true);
        let p = b.picker.as_mut().expect("the question");
        assert_eq!(p.kind, Kind::ConfirmRestore);
        assert!(
            p.message
                .as_deref()
                .unwrap()
                .starts_with("1 pane in 1 session")
        );
        use crossterm::event::{KeyCode, KeyModifiers};
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        assert_eq!(
            p.key(&key(KeyCode::Char('w'))),
            crate::picker::Outcome::Submit("wait".into())
        );
        assert_eq!(
            p.key(&key(KeyCode::Enter)),
            crate::picker::Outcome::Submit("y".into())
        );
        assert_eq!(
            p.key(&key(KeyCode::Char('r'))),
            crate::picker::Outcome::Submit("y".into())
        );
        assert_eq!(p.key(&key(KeyCode::Esc)), crate::picker::Outcome::Cancel);
        assert!(b.restore_offer.is_some());
        // An upgrade in place asks nothing.
        let (mut c, _) = app("offer-c");
        c.start_snapshots_in(dir, "1", false);
        assert!(c.picker.is_none());
    }

    #[test]
    fn a_session_hung_up_keeps_its_snapshot_until_someone_types() {
        let (mut a, dir) = app("hangup");
        a.start_snapshots_in(dir.clone(), "1", false);
        with_pane_in(&mut a, 1, 1);
        with_pane_in(&mut a, 1, 2);
        a.write_snapshot();
        let path = restore::current(&dir, "1");
        let full = std::fs::read_to_string(&path).unwrap();
        // A shutdown: every shell hangs up with nobody at the keyboard, and
        // the server, still running, sees its panes go one by one.
        let t = Instant::now();
        a.pane_ended_alone(t);
        assert!(a.snapshot_held);
        a.workspaces.get_mut(&1).unwrap().tree = Default::default();
        a.note_snapshot(t);
        a.write_snapshot();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            full,
            "neither shrunk nor removed by a server that ends empty"
        );
        // Someone types: it was a pane ending, not the session, and the
        // snapshot catches up.
        a.handle(AppEvent::Input(Event::Key(KeyEvent::new(
            crossterm::event::KeyCode::Char('x'),
            crossterm::event::KeyModifiers::NONE,
        ))));
        assert!(!a.snapshot_held);
        assert!(a.snapshot_due.is_some());
        a.write_snapshot();
        assert!(!path.exists(), "an empty server's own is removed again");
    }

    #[test]
    fn a_pane_its_user_closes_shrinks_the_snapshot() {
        let (mut a, dir) = app("by-hand");
        a.start_snapshots_in(dir, "1", false);
        let t = Instant::now();
        // A resize or a focus report is a terminal talking, not a person.
        a.handle(AppEvent::Input(Event::Resize(100, 30)));
        a.handle(AppEvent::Input(Event::FocusGained));
        assert_eq!(a.last_typed, None);
        a.handle(AppEvent::Input(Event::Paste("exit".into())));
        let typed = a.last_typed.expect("a paste is someone at the keyboard");
        a.pane_ended_alone(typed + Duration::from_millis(200));
        assert!(!a.snapshot_held, "`exit` and Enter, then the pane ends");
        a.pane_ended_alone(typed + BY_HAND + Duration::from_secs(1));
        assert!(
            a.snapshot_held,
            "an end long after the last key is not theirs"
        );
        // Standalone keeps no snapshot, and holds nothing.
        let (mut b, _) = app("by-hand-standalone");
        b.pane_ended_alone(t);
        assert!(!b.snapshot_held);
    }

    #[test]
    fn typing_is_keys_pastes_and_presses_not_releases_or_motion() {
        use crossterm::event::{KeyCode, KeyEventState, KeyModifiers};
        let mouse = |kind| {
            Event::Mouse(MouseEvent {
                kind,
                column: 1,
                row: 1,
                modifiers: KeyModifiers::NONE,
            })
        };
        assert!(is_typing(&Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        ))));
        assert!(!is_typing(&Event::Key(KeyEvent {
            kind: KeyEventKind::Release,
            state: KeyEventState::NONE,
            ..KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        })));
        assert!(is_typing(&mouse(MouseEventKind::Down(MouseButton::Left))));
        assert!(is_typing(&mouse(MouseEventKind::ScrollUp)));
        assert!(!is_typing(&mouse(MouseEventKind::Moved)));
        assert!(!is_typing(&Event::FocusLost));
    }

    #[test]
    fn a_signal_to_the_server_quits_it_through_the_loop() {
        let (mut a, _) = app("terminate");
        a.handle(AppEvent::Terminate(libc::SIGTERM));
        assert!(a.quit, "so the loop ends and writes the snapshot");
    }

    /// The fresh server's first shell, there when the offer is answered,
    /// starts again in the snapshot's first place: its directory and its
    /// command. It used to keep its place as it was, so a one-pane snapshot
    /// restored nothing at all.
    #[test]
    fn answering_the_offer_starts_the_first_shell_again_where_it_was() {
        let (mut a, dir) = app("refill");
        let place = dir.join("work");
        std::fs::create_dir_all(&place).unwrap();
        let place = place.canonicalize().unwrap();
        a.open_pane(None).unwrap();
        let first = *a.panes.keys().next().unwrap();
        let before = a.panes[&first].pid;
        a.restore_offer = Some(restore::Server {
            version: restore::VERSION,
            saved: 0,
            active: a.session_name().to_string(),
            sessions: vec![restore::Session {
                name: a.session_name().to_string(),
                current: 1,
                workspaces: vec![restore::Workspace {
                    n: 1,
                    layout: Some(Spec {
                        cwd: Some(place.display().to_string()),
                        ..Spec::default()
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            scratchpad: vec![],
        });
        a.accept_restore(false);
        assert_eq!(a.panes.len(), 1, "no pane added beside it");
        let p = &a.panes[&first];
        assert_ne!(p.pid, before, "started again");
        let mut cwd = None;
        for _ in 0..100 {
            cwd = p.cwd();
            if cwd.as_deref() == Some(place.as_path()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(cwd.as_deref(), Some(place.as_path()));
        assert!(a.restore_into.is_empty());
        assert_eq!(
            a.status.as_deref(),
            Some("restored 1 pane: Enter runs what is on each prompt")
        );
    }

    #[test]
    fn restoring_reuses_the_panes_there_and_names_what_was_named() {
        let (mut a, _) = app("restore");
        // The shell a new server opens first.
        with_pane_in(&mut a, 1, 1);
        let snap = restore::Server {
            version: restore::VERSION,
            saved: 0,
            active: a.session_name().to_string(),
            sessions: vec![restore::Session {
                name: a.session_name().to_string(),
                current: 1,
                accent: Some("#ff6a6a".into()),
                workspaces: vec![
                    restore::Workspace {
                        n: 1,
                        layout: Some(Spec::default()),
                        ..Default::default()
                    },
                    restore::Workspace {
                        n: 4,
                        name: Some("notes".into()),
                        ..Default::default()
                    },
                ],
            }],
            scratchpad: vec![],
        };
        let (opened, failed) = a.restore(&snap, Typing::Wait);
        assert_eq!(
            (opened, failed),
            (0, None),
            "the one pane took the one place"
        );
        assert_eq!(a.active().tree.panes(), vec![1]);
        assert_eq!(a.current, 1);
        assert_eq!(
            a.workspaces.get(&4).and_then(|w| w.name.as_deref()),
            Some("notes")
        );
        assert_eq!(
            a.session_accent(),
            Some(crate::theme::Color::Rgb(255, 106, 106))
        );
    }
}
