//! Panes closed by hand: remembered as they close, reopened as new shells
//! where they were, listed with what they showed (`crate::closed`; DESIGN.md,
//! "A closed pane is remembered, not kept").

use super::App;
use super::layouts::{Typing, start_dir, typed};
use crate::closed::{self, Closed};
use crate::layout::PaneId;
use crate::picker::{Item, Kind, Picker, Target};

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl App {
    /// What pane `id` is, while its process is still there to be asked, and
    /// the end of its text.
    pub(super) fn closed_record(&self, id: PaneId) -> Option<(Closed, Vec<String>)> {
        let p = self.panes.get(&id)?;
        let (cwd, command) = self.pane_about()(id);
        let lines = {
            let term = p.term.lock();
            let (top, bottom) = crate::panetext::line_range(&term);
            let first = top.max(bottom + 1 - closed::LINES as i32);
            crate::panetext::lines(&term, first, bottom)
        };
        let c = Closed {
            closed: now_secs(),
            server: self.server_name.clone().unwrap_or_default(),
            name: p.name.clone(),
            title: p.clean_title().to_string(),
            program: p.program(),
            cwd,
            command,
            text: None,
            reopened: false,
        };
        Some((c, lines))
    }

    /// Remember pane `id` before `close_pane` hangs it up. A failure to
    /// write is said, and the pane still closes: losing the record is
    /// better than a pane that will not go.
    pub(super) fn remember_closed(&mut self, id: PaneId) {
        let Some(dir) = self.closed_dir.clone() else {
            return;
        };
        let Some((c, lines)) = self.closed_record(id) else {
            return;
        };
        if let Err(e) = closed::add(&dir, c, id, &lines) {
            crate::journal::error(format!("closed panes: {e:#}"));
            self.status = Some(format!("closed panes: {e:#}"));
        }
    }

    /// `reopen_pane` (`None`: the last one not reopened yet) or Enter in
    /// `closed_panes`: a shell in its directory, its command run again, its
    /// name put back, in the current workspace.
    pub(super) fn reopen_closed(&mut self, at: Option<usize>) {
        let Some(dir) = self.closed_dir.clone() else {
            self.status = Some("reopen_pane: no state directory ($XDG_STATE_HOME, $HOME)".into());
            return;
        };
        let idx = match closed::read(&dir) {
            Ok(i) => i,
            Err(e) => {
                self.status = Some(format!("reopen_pane: {e:#}"));
                return;
            }
        };
        let Some(i) = at.or_else(|| closed::last_open(&idx)) else {
            self.status = Some("reopen_pane: no closed pane left to reopen".into());
            return;
        };
        let Some(c) = idx.panes.get(i).cloned() else {
            return;
        };
        let cwd = c.cwd.as_deref().and_then(start_dir).or_else(dirs::home_dir);
        match self.open_pane_with(None, None, cwd, &[], None) {
            Ok(id) => {
                if let Some(p) = self.panes.get_mut(&id) {
                    if let Some(cmd) = &c.command {
                        p.write(typed(cmd, Typing::Run));
                    }
                    p.name = c.name.clone();
                }
                if let Err(e) = closed::mark_reopened(&dir, i) {
                    self.status = Some(format!("reopen_pane: {e:#}"));
                }
            }
            Err(e) => self.status = Some(format!("reopen_pane: {e:#}")),
        }
        self.dirty = true;
    }

    /// `closed_panes`: every pane remembered, newest first.
    pub(super) fn open_closed_picker(&mut self) {
        let Some(dir) = self.closed_dir.clone() else {
            self.status = Some("closed_panes: no state directory ($XDG_STATE_HOME, $HOME)".into());
            return;
        };
        let idx = match closed::read(&dir) {
            Ok(i) => i,
            Err(e) => {
                self.status = Some(format!("closed_panes: {e:#}"));
                return;
            }
        };
        if idx.panes.is_empty() {
            self.status = Some("closed_panes: no pane closed yet".into());
            return;
        }
        let now = now_secs();
        let items = idx
            .panes
            .iter()
            .enumerate()
            .map(|(i, c)| Item {
                label: c.label().to_string(),
                detail: c.detail(now),
                target: Target::Closed(i),
                current: false,
            })
            .collect();
        self.picker = Some(Picker::new(Kind::ClosedPanes, "closed panes", items));
        self.dirty = true;
    }

    /// Ctrl+O in `closed_panes`: the pane's text in a float, in the pager at
    /// its end, as `logs` shows the log.
    pub(super) fn show_closed(&mut self, i: usize) {
        let Some(dir) = self.closed_dir.clone() else {
            return;
        };
        let file = closed::read(&dir)
            .ok()
            .and_then(|idx| idx.panes.get(i).and_then(|c| c.text.clone()))
            .map(|t| dir.join(t))
            .filter(|p| p.is_file());
        let Some(path) = file else {
            self.status = Some("closed_panes: its text is gone".into());
            return;
        };
        #[cfg(test)]
        {
            self.closed_shown.push(path);
            return;
        }
        #[allow(unreachable_code)]
        let quoted = format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
        let cmd = match self.config.settings.logs_open {
            crate::config::LogsOpen::Pager => format!("less -R +G -- {quoted}"),
            crate::config::LogsOpen::Editor => {
                format!("\"${{VISUAL:-${{EDITOR:-vi}}}}\" + {quoted}")
            }
        };
        if let Err(e) = self.open_pane_with(Some(&cmd), None, None, &[], Some((80, 80))) {
            self.status = Some(format!("closed_panes: {e:#}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Action;
    use crate::layout::Placement;

    fn app(tag: &str) -> App {
        let config =
            crate::config::load_from(None, None, Some(r#"ranma.set { shell = "/bin/sh" }"#))
                .unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 120, 40);
        a.closed_dir = Some(crate::scratch::dir(&format!("app-closed-{tag}")));
        a
    }

    fn key(
        code: crossterm::event::KeyCode,
        mods: crossterm::event::KeyModifiers,
    ) -> crossterm::event::KeyEvent {
        crossterm::event::KeyEvent::new(code, mods)
    }

    fn remember(a: &App, c: Closed) {
        closed::add(
            a.closed_dir.as_ref().unwrap(),
            c,
            1,
            &["it said this".into()],
        )
        .unwrap();
    }

    #[test]
    fn closing_a_pane_remembers_it_and_reopen_brings_a_shell_back_there() {
        let mut a = app("roundtrip");
        a.run_action(Action::NewPane);
        let first = a.focused().unwrap();
        a.run_action(Action::NewPane);
        let id = a.focused().unwrap();
        assert_ne!(first, id);
        a.rename_pane(id, "api");
        a.run_action(Action::ClosePane);
        assert!(!a.panes.contains_key(&id));
        let dir = a.closed_dir.clone().unwrap();
        let idx = closed::read(&dir).unwrap();
        assert_eq!(idx.panes.len(), 1);
        assert_eq!(idx.panes[0].name.as_deref(), Some("api"));
        assert!(dir.join(idx.panes[0].text.as_ref().unwrap()).is_file());

        a.run_action(Action::ReopenPane);
        let back = a.focused().unwrap();
        assert!(back != first && back != id);
        assert_eq!(a.panes[&back].name.as_deref(), Some("api"));
        assert!(closed::read(&dir).unwrap().panes[0].reopened);
        // Nothing left that was not reopened.
        a.status = None;
        a.run_action(Action::ReopenPane);
        assert!(a.status.as_deref().unwrap().contains("no closed pane left"));
    }

    #[test]
    fn the_list_reopens_the_one_chosen_and_shows_what_it_showed() {
        let mut a = app("picker");
        a.run_action(Action::ClosedPanes);
        assert!(a.picker.is_none());
        assert!(a.status.as_deref().unwrap().contains("no pane closed yet"));
        remember(
            &a,
            Closed {
                closed: 1,
                title: "older".into(),
                command: Some("true".into()),
                cwd: Some("/nonexistent/gone".into()),
                ..Default::default()
            },
        );
        remember(
            &a,
            Closed {
                closed: 2,
                title: "newer".into(),
                ..Default::default()
            },
        );
        a.run_action(Action::ClosedPanes);
        let p = a.picker.as_ref().unwrap();
        assert_eq!(p.kind, Kind::ClosedPanes);
        assert_eq!(p.items()[0].label, "newer");
        let spec = a.picker_spec().unwrap().0;
        assert!(spec.footer.iter().any(|(k, _)| k == "^O"));

        a.picker_key(&key(
            crossterm::event::KeyCode::Char('o'),
            crossterm::event::KeyModifiers::CONTROL,
        ));
        assert!(a.picker.is_none());
        assert_eq!(a.closed_shown.len(), 1);
        let text = std::fs::read_to_string(&a.closed_shown[0]).unwrap();
        assert!(text.contains("it said this"));

        a.run_action(Action::ClosedPanes);
        a.picker_key(&key(
            crossterm::event::KeyCode::Down,
            crossterm::event::KeyModifiers::NONE,
        ));
        a.picker_key(&key(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        ));
        // The older one: its directory is gone, so the shell starts at home.
        assert!(a.focused().is_some());
        let idx = closed::read(a.closed_dir.as_ref().unwrap()).unwrap();
        assert!(idx.panes[1].reopened && !idx.panes[0].reopened);
    }

    #[test]
    fn without_a_state_directory_both_say_so() {
        let mut a = app("nodir");
        a.closed_dir = None;
        a.run_action(Action::ReopenPane);
        assert!(a.status.as_deref().unwrap().contains("no state directory"));
        a.run_action(Action::ClosedPanes);
        assert!(a.status.as_deref().unwrap().contains("no state directory"));
        // Closing still works, and remembers nothing.
        let ws = a.workspaces.get_mut(&1).unwrap();
        ws.tree.insert(7, None, None, Placement::Dwindle);
        a.remember_closed(7);
        a.show_closed(0);
    }

    #[test]
    fn a_text_that_is_gone_or_an_index_unreadable_is_said() {
        let mut a = app("gone");
        let dir = a.closed_dir.clone().unwrap();
        remember(&a, Closed::default());
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "txt") {
                std::fs::remove_file(p).unwrap();
            }
        }
        a.show_closed(0);
        assert!(a.status.as_deref().unwrap().contains("its text is gone"));
        std::fs::write(dir.join("index.toml"), "version = 9\n").unwrap();
        a.run_action(Action::ReopenPane);
        assert!(a.status.as_deref().unwrap().contains("format 9"));
        a.run_action(Action::ClosedPanes);
        assert!(a.status.as_deref().unwrap().contains("format 9"));
    }
}
