//! Whole workspaces within a session: swapping two (which moves one to a
//! free number), merging one into another (DESIGN.md, "Whole workspaces
//! move as one") and closing one ("Closing a workspace stays where you are").

use super::{App, SCRATCHPAD};
use crate::action::WorkspaceTarget;
use crate::layout::PaneId;
use crate::picker::{Kind, Picker};

impl App {
    /// The workspace these act on, or why there is none: the scratchpad is
    /// a layer over the workspaces, not one of the numbered row.
    fn shown_numbered(&mut self, what: &str) -> Option<u8> {
        if self.scratch_shown || self.current == SCRATCHPAD {
            self.status = Some(format!(
                "{what}: the scratchpad is not a numbered workspace"
            ));
            return None;
        }
        Some(self.current)
    }

    /// `swap_workspace`: the current workspace and `t` trade numbers, each
    /// whole (panes, name, layout, marks), and the view goes with the
    /// current one, so what is on screen stays on screen under its new
    /// number. Nothing at `t` makes it a move.
    pub(super) fn swap_workspace(&mut self, t: &WorkspaceTarget) {
        let Some(n) = self.shown_numbered("swap_workspace") else {
            return;
        };
        let m = self.resolve(t);
        if m == n || m == SCRATCHPAD {
            return;
        }
        let here = self.workspaces.remove(&n).unwrap_or_default();
        let there = self.workspaces.remove(&m);
        let moved = there
            .as_ref()
            .is_none_or(|w| w.is_empty() && w.name.is_none());
        self.workspaces.insert(m, here);
        if let Some(w) = there {
            self.workspaces.insert(n, w);
        }
        self.current = m;
        // `workspace last` goes back to the number left, as any switch does.
        self.last_workspace = Some(n);
        self.status = Some(if moved {
            format!("workspace {n} moved to {m}")
        } else {
            format!("workspaces {n} and {m} swapped")
        });
        self.tidy();
        self.relayout();
        self.dirty = true;
    }

    /// `merge_workspace`: every pane of the current workspace into `t`,
    /// tiles in their order placed as a pane sent there is, floats where
    /// they were; the focused one keeps the focus. Its name and layout stay
    /// behind with the empty workspace, which goes unless it is named.
    pub(super) fn merge_workspace(&mut self, t: &WorkspaceTarget) {
        let Some(n) = self.shown_numbered("merge_workspace") else {
            return;
        };
        if matches!(t, WorkspaceTarget::Empty) {
            self.status = Some("merge_workspace: into an empty one is swap_workspace empty".into());
            return;
        }
        let m = self.resolve(t);
        if m == n || m == SCRATCHPAD {
            return;
        }
        let ws = self.active();
        let focused = ws.focused;
        let mut panes = ws.tree.panes();
        panes.extend(ws.floating.iter().map(|(p, _)| *p));
        if panes.is_empty() {
            self.status = Some(format!("merge_workspace: workspace {n} is empty"));
            return;
        }
        let count = panes.len();
        // The focused pane goes last, so it is the one focused there.
        if let Some(f) = focused
            && let Some(i) = panes.iter().position(|p| *p == f)
        {
            let f = panes.remove(i);
            panes.push(f);
        }
        for id in panes {
            self.move_pane_to(id, m, false);
        }
        self.switch_workspace(m);
        self.status = Some(format!(
            "{count} pane{} of workspace {n} merged into {m}",
            if count == 1 { "" } else { "s" }
        ));
        self.dirty = true;
    }

    /// `close_workspace`: the current workspace, or `t`. Nothing moves the
    /// view: closing another one leaves you where you are, and closing this
    /// one leaves you on its number, empty.
    pub(super) fn close_workspace(&mut self, t: Option<&WorkspaceTarget>) {
        let n = match t {
            None => match self.shown_numbered("close_workspace") {
                Some(n) => n,
                None => return,
            },
            Some(t) => self.resolve(t),
        };
        self.close_workspace_number(n);
    }

    /// Close workspace `n` of the shown session, asking first when a pane in
    /// it runs something other than its shell, or when it holds every pane
    /// there is (closing them all ends ranma). The question names what would
    /// end, so "y" is answered knowing it.
    pub(super) fn close_workspace_number(&mut self, n: u8) {
        if n == SCRATCHPAD {
            self.status =
                Some("close_workspace: the scratchpad is not a numbered workspace".into());
            return;
        }
        let Some(ws) = self
            .workspaces
            .get(&n)
            .filter(|w| !w.is_empty() || w.name.is_some() || w.hidden)
        else {
            self.status = Some(format!("workspace {n} has nothing to close"));
            return;
        };
        let label = match &ws.name {
            Some(name) => format!("workspace {n} ({name})"),
            None => format!("workspace {n}"),
        };
        let panes = ws.panes();
        let shell = self.shell_name();
        let mut running: Vec<String> = Vec::new();
        for id in &panes {
            let program = self
                .panes
                .get(id)
                .and_then(|p| p.running(&shell))
                .map(|r| r.name());
            if let Some(p) = program
                && !running.contains(&p)
            {
                running.push(p);
            }
        }
        let every = !panes.is_empty() && panes.len() == self.panes.len();
        if running.is_empty() && !every {
            self.close_workspace_now(n, panes);
            return;
        }
        let mut question = format!("Close {label}");
        if !running.is_empty() {
            question.push_str(", ending ");
            question.push_str(&say_list(&running));
        }
        question.push('?');
        if every {
            question.push_str(" It holds every pane, so ranma quits.");
        }
        self.picker = Some(Picker::question(
            Kind::ConfirmCloseWorkspace(n, panes),
            "close workspace",
            format!("{question}   y or Enter closes · any other key keeps it"),
        ));
        self.dirty = true;
    }

    /// Close `ids`, those still in workspace `n` (one asked about may have
    /// moved or ended while the question was up), each as `close_pane`
    /// would: `before_close` may keep one, and each is remembered for
    /// `reopen_pane`. When none is kept, the workspace's name and layout
    /// go with it.
    pub(super) fn close_workspace_now(&mut self, n: u8, ids: Vec<PaneId>) {
        let (mut closed, mut kept) = (0usize, 0usize);
        for id in ids {
            if self.locate(id) != Some(n) {
                continue;
            }
            if !self.close_allowed(id) {
                kept += 1;
                continue;
            }
            self.remember_closed(id);
            self.close_pane(id);
            closed += 1;
            if self.quit {
                return;
            }
        }
        let panes = |c: usize| {
            if c == 1 {
                "1 pane".to_string()
            } else {
                format!("{c} panes")
            }
        };
        if kept > 0 {
            self.status = Some(format!(
                "workspace {n}: a before_close hook kept {}, {} closed",
                panes(kept),
                closed
            ));
        } else {
            // A pane opened there while the question was up stays, and so
            // does the workspace holding it.
            if self.workspaces.get(&n).is_some_and(|w| w.is_empty()) {
                self.rename_workspace(n, "");
                if n == self.current {
                    self.workspaces.insert(n, Default::default());
                } else {
                    self.workspaces.remove(&n);
                }
            }
            self.status = Some(if closed == 0 {
                format!("workspace {n} closed")
            } else {
                format!("workspace {n} closed with {}", panes(closed))
            });
        }
        self.tidy();
        self.relayout();
        self.dirty = true;
    }
}

/// `a`, `a and b`, `a, b and c`, `a, b, c and 2 more`.
fn say_list(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] if words.len() <= 3 => format!("{} and {last}", init.join(", ")),
        _ => format!("{} and {} more", words[..3].join(", "), words.len() - 3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Action;
    use crate::layout::Rect;
    use crate::layout::{PaneId, Placement};

    fn app() -> App {
        let config = crate::config::load_from(None, None, None).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        App::new(config, tx, 120, 40)
    }

    fn tile(a: &mut App, n: u8, id: PaneId) {
        let ws = a.workspaces.entry(n).or_default();
        ws.tree.insert(id, ws.focused, None, Placement::Dwindle);
        ws.focused = Some(id);
    }

    fn panes(a: &App, n: u8) -> Vec<PaneId> {
        a.workspaces.get(&n).map(|w| w.panes()).unwrap_or_default()
    }

    #[test]
    fn swapping_trades_two_workspaces_whole_and_follows() {
        let mut a = app();
        tile(&mut a, 1, 1);
        tile(&mut a, 1, 2);
        a.workspaces.get_mut(&1).unwrap().name = Some("code".into());
        tile(&mut a, 3, 3);
        a.current = 1;
        a.run_action("swap_workspace 3".parse().unwrap());
        assert_eq!(a.current, 3);
        assert_eq!(panes(&a, 3), vec![1, 2]);
        assert_eq!(a.workspaces[&3].name.as_deref(), Some("code"));
        assert_eq!(panes(&a, 1), vec![3]);
        assert_eq!(a.status.as_deref(), Some("workspaces 1 and 3 swapped"));
        // Back again with `last`, which is where the view came from.
        a.run_action(Action::SwapWorkspace(WorkspaceTarget::Last));
        assert_eq!((a.current, panes(&a, 1)), (1, vec![1, 2]));
    }

    #[test]
    fn swapping_with_nothing_there_moves_it_and_next_walks_it_along() {
        let mut a = app();
        tile(&mut a, 2, 7);
        a.current = 2;
        a.run_action("swap_workspace 5".parse().unwrap());
        assert_eq!(a.current, 5);
        assert_eq!(panes(&a, 5), vec![7]);
        assert!(
            !a.workspaces.contains_key(&2),
            "the empty one is tidied away"
        );
        assert_eq!(a.status.as_deref(), Some("workspace 2 moved to 5"));
        a.run_action("swap_workspace next".parse().unwrap());
        assert_eq!((a.current, panes(&a, 6)), (6, vec![7]));
        a.run_action("swap_workspace prev".parse().unwrap());
        assert_eq!((a.current, panes(&a, 5)), (5, vec![7]));
        // Onto itself, nothing.
        a.status = None;
        a.run_action("swap_workspace 5".parse().unwrap());
        assert_eq!(a.status, None);
    }

    #[test]
    fn merging_moves_every_pane_and_keeps_the_focus_on_the_one_focused() {
        let mut a = app();
        tile(&mut a, 1, 1);
        tile(&mut a, 1, 2);
        a.workspaces.get_mut(&1).unwrap().floating.push((
            3,
            Rect {
                x: 2,
                y: 2,
                w: 20,
                h: 10,
            },
        ));
        a.workspaces.get_mut(&1).unwrap().focused = Some(1);
        tile(&mut a, 4, 9);
        a.current = 1;
        a.run_action("merge_workspace 4".parse().unwrap());
        assert_eq!(a.current, 4);
        let ws = &a.workspaces[&4];
        assert_eq!(ws.tree.panes().len(), 3, "9, 2 and 1 tiled");
        assert!(ws.is_floating(3), "a float stays a float");
        assert_eq!(ws.focused, Some(1));
        assert!(!a.workspaces.contains_key(&1));
        assert_eq!(
            a.status.as_deref(),
            Some("3 panes of workspace 1 merged into 4")
        );
    }

    #[test]
    fn what_cannot_be_merged_or_swapped_says_why() {
        let mut a = app();
        a.current = 1;
        a.run_action("merge_workspace 2".parse().unwrap());
        assert_eq!(
            a.status.as_deref(),
            Some("merge_workspace: workspace 1 is empty")
        );
        a.run_action("merge_workspace empty".parse().unwrap());
        assert!(
            a.status
                .as_deref()
                .unwrap()
                .contains("swap_workspace empty")
        );
        tile(&mut a, 1, 1);
        a.status = None;
        a.run_action("merge_workspace 1".parse().unwrap());
        assert_eq!(a.status, None);
        a.scratch_shown = true;
        a.run_action("swap_workspace 2".parse().unwrap());
        assert!(a.status.as_deref().unwrap().contains("scratchpad"));
        a.run_action("merge_workspace 2".parse().unwrap());
        assert!(a.status.as_deref().unwrap().contains("scratchpad"));
    }

    #[test]
    fn one_pane_is_said_as_one() {
        let mut a = app();
        tile(&mut a, 1, 1);
        a.current = 1;
        a.run_action("merge_workspace next".parse().unwrap());
        assert_eq!(
            a.status.as_deref(),
            Some("1 pane of workspace 1 merged into 2")
        );
        assert_eq!(panes(&a, 2), vec![1]);
    }

    #[test]
    fn they_read_and_print_as_written() {
        for line in [
            "swap_workspace 3",
            "swap_workspace next",
            "merge_workspace last",
            "close_workspace",
            "close_workspace 4",
            "close_workspace prev",
        ] {
            assert_eq!(line.parse::<Action>().unwrap().to_string(), line);
        }
        for bad in [
            "close_workspace empty",
            "close_workspace 0",
            "close_workspace 3 4",
        ] {
            assert!(bad.parse::<Action>().is_err(), "{bad} parsed");
        }
    }

    /// An app whose panes are real shells (`/bin/sh`), remembering what it
    /// closes in a directory of the test's own.
    fn shells(tag: &str, lua: &str) -> App {
        let lua = format!("ranma.set {{ shell = \"/bin/sh\" }}\n{lua}");
        let config = crate::config::load_from(None, None, Some(&lua)).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 120, 40);
        a.closed_dir = Some(crate::scratch::dir(&format!("app-closews-{tag}")));
        a
    }

    /// Open a pane on workspace `n` (running `cmd`, else a shell) and come
    /// back to workspace 1.
    fn open_on(a: &mut App, n: u8, cmd: Option<&str>) -> PaneId {
        a.run_action(Action::Workspace(WorkspaceTarget::Index(n)));
        match cmd {
            Some(c) => a.run_action(Action::Exec(c.into())),
            None => a.run_action(Action::NewPane),
        }
        let id = a.focused().unwrap();
        a.run_action(Action::Workspace(WorkspaceTarget::Index(1)));
        id
    }

    /// Wait until what the pane runs goes by `name`: right after the spawn
    /// it is not `sh` yet, or `sh` about to become the program.
    fn until_running(a: &App, id: PaneId, name: &str) {
        let start = std::time::Instant::now();
        loop {
            let now = a.panes[&id].running("/bin/sh").map(|r| r.name());
            if now.as_deref() == Some(name) {
                return;
            }
            assert!(
                start.elapsed().as_secs() < 10,
                "pane {id} never ran {name}: {now:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Wait until the pane's shell has started: before its own exec the
    /// child still goes by the name of what forked it.
    fn until_at_prompt(a: &App, id: PaneId) {
        let start = std::time::Instant::now();
        while let Some(r) = a.panes[&id].running("/bin/sh") {
            assert!(start.elapsed().as_secs() < 10, "pane {id} runs {r:?}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn press(a: &mut App, c: char, mods: crossterm::event::KeyModifiers) {
        a.picker_key(&crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char(c),
            mods,
        ));
    }

    #[test]
    fn closing_another_workspace_closes_its_panes_and_stays_where_you_are() {
        let mut a = shells("other", "");
        a.run_action(Action::NewPane);
        let here = a.focused().unwrap();
        let x = open_on(&mut a, 3, None);
        let y = open_on(&mut a, 3, None);
        until_at_prompt(&a, x);
        until_at_prompt(&a, y);
        a.rename_workspace(3, "logs");
        a.run_action("close_workspace 3".parse().unwrap());
        assert!(
            a.picker.is_none(),
            "shells at their prompt are not asked about"
        );
        assert_eq!(a.current, 1, "the view stays");
        assert_eq!(a.focused(), Some(here));
        assert!(!a.panes.contains_key(&x) && !a.panes.contains_key(&y));
        assert!(!a.workspaces.contains_key(&3), "its name goes with it");
        assert_eq!(a.status.as_deref(), Some("workspace 3 closed with 2 panes"));
        let idx = crate::closed::read(a.closed_dir.as_ref().unwrap()).unwrap();
        assert_eq!(idx.panes.len(), 2, "both can be reopened");
    }

    #[test]
    fn closing_this_one_leaves_its_number_empty_and_unnamed() {
        let mut a = shells("this", "");
        a.run_action(Action::NewPane);
        let one = a.focused().unwrap();
        a.run_action(Action::Workspace(WorkspaceTarget::Index(2)));
        a.run_action(Action::NewPane);
        a.rename_workspace(2, "scratch");
        a.run_action(Action::CloseWorkspace(None));
        assert_eq!(a.current, 2);
        assert!(a.active().is_empty());
        assert_eq!(a.workspaces[&2].name, None);
        assert!(a.panes.contains_key(&one), "workspace 1 is untouched");
        assert_eq!(a.status.as_deref(), Some("workspace 2 closed with 1 pane"));
    }

    #[test]
    fn a_running_program_is_asked_about_and_only_yes_closes() {
        let mut a = shells("ask", "");
        a.run_action(Action::NewPane);
        // `exec`, so that every shell becomes it: dash may stay for a plain
        // `sleep 30`, and is then named by its line, as below.
        let busy = open_on(&mut a, 4, Some("exec sleep 30"));
        let idle = open_on(&mut a, 4, None);
        until_running(&a, busy, "sleep");
        until_at_prompt(&a, idle);
        a.run_action("close_workspace 4".parse().unwrap());
        let p = a.picker.as_ref().expect("asked");
        assert!(matches!(p.kind, Kind::ConfirmCloseWorkspace(4, _)));
        assert_eq!(
            p.message.as_deref(),
            Some("Close workspace 4, ending sleep?   y or Enter closes · any other key keeps it")
        );
        press(&mut a, 'n', crossterm::event::KeyModifiers::NONE);
        assert!(a.picker.is_none());
        assert!(a.panes.contains_key(&busy), "no keeps it");
        assert_eq!(a.workspaces[&4].len(), 2);

        a.run_action("close_workspace 4".parse().unwrap());
        press(&mut a, 'y', crossterm::event::KeyModifiers::NONE);
        assert!(!a.panes.contains_key(&busy));
        assert!(!a.workspaces.contains_key(&4));
        assert_eq!(a.current, 1);
    }

    /// The shell itself runs the first half of `a && b`, and used to pass for
    /// one at its prompt: the workspace closed without a question.
    #[test]
    fn a_line_its_shell_is_still_running_is_asked_about_and_remembered() {
        let mut a = shells("line", "");
        a.run_action(Action::NewPane);
        let line = "sleep 30 && echo done";
        let busy = open_on(&mut a, 4, Some(line));
        until_running(&a, busy, line);
        a.run_action("close_workspace 4".parse().unwrap());
        let msg = a.picker.as_ref().expect("asked").message.clone().unwrap();
        assert!(
            msg.starts_with("Close workspace 4, ending sleep 30 && echo done?"),
            "{msg}"
        );
        press(&mut a, 'y', crossterm::event::KeyModifiers::NONE);
        assert!(!a.panes.contains_key(&busy));
        // What `reopen_pane` types is the line, not `sh -c '...'`.
        let idx = crate::closed::read(a.closed_dir.as_ref().unwrap()).unwrap();
        assert_eq!(idx.panes[0].command.as_deref(), Some(line));
    }

    /// Nothing is left to lose in a pane that stayed after its command ended,
    /// though the OS has no words for it either.
    #[test]
    fn a_pane_whose_command_ended_is_not_asked_about() {
        let config = crate::config::load_from(
            None,
            None,
            Some("ranma.set { shell = \"/bin/sh\", remain_on_exit = \"on\" }"),
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 120, 40);
        a.run_action(Action::NewPane);
        let ended = open_on(&mut a, 4, Some("true && true"));
        crate::app::testing::pump(&mut a, &rx, |a| a.dead.contains_key(&ended));
        assert_eq!(a.panes[&ended].running("/bin/sh"), None);
        a.run_action("close_workspace 4".parse().unwrap());
        assert!(a.picker.is_none(), "not asked");
        assert!(!a.panes.contains_key(&ended));
    }

    #[test]
    fn a_pane_the_os_cannot_read_runs_what_it_was_started_with() {
        let mut a = shells("unread", "");
        a.run_action(Action::NewPane);
        let shell = a.focused().unwrap();
        let busy = open_on(&mut a, 4, Some("sleep 30 && echo done"));
        let line = crate::pane::Running::Line("sleep 30 && echo done".into());
        assert_eq!(a.panes[&busy].unread(true), Some(line));
        assert_eq!(a.panes[&busy].unread(false), None, "its process is gone");
        assert_eq!(a.panes[&shell].unread(true), None, "a shell of its own");
    }

    #[test]
    fn a_pane_that_left_while_asked_is_not_closed_and_its_workspace_stays() {
        let mut a = shells("moved", "");
        a.run_action(Action::NewPane);
        let busy = open_on(&mut a, 5, Some("exec sleep 30"));
        until_running(&a, busy, "sleep");
        a.run_action("close_workspace 5".parse().unwrap());
        assert!(a.picker.is_some());
        // Meanwhile it moves to workspace 6.
        a.move_pane_to(busy, 6, false);
        press(&mut a, 'y', crossterm::event::KeyModifiers::NONE);
        assert!(a.panes.contains_key(&busy));
        assert_eq!(a.status.as_deref(), Some("workspace 5 closed"));
    }

    #[test]
    fn the_last_panes_of_ranma_are_asked_about_even_at_a_prompt() {
        let mut a = shells("every", "");
        a.run_action(Action::NewPane);
        a.run_action(Action::CloseWorkspace(None));
        let msg = a.picker.as_ref().unwrap().message.clone().unwrap();
        assert!(msg.starts_with("Close workspace 1? It holds every pane, so ranma quits."));
        press(&mut a, 'y', crossterm::event::KeyModifiers::NONE);
        assert!(a.quit);
    }

    #[test]
    fn a_before_close_hook_keeps_its_pane_and_the_workspace_with_it() {
        let mut a = shells(
            "hook",
            r#"ranma.on("before_close", function(e) return e.title ~= "keep" end)"#,
        );
        a.run_action(Action::NewPane);
        let kept = open_on(&mut a, 2, None);
        let gone = open_on(&mut a, 2, None);
        until_at_prompt(&a, kept);
        until_at_prompt(&a, gone);
        a.rename_pane(kept, "keep");
        a.run_action("close_workspace 2".parse().unwrap());
        assert!(a.panes.contains_key(&kept) && !a.panes.contains_key(&gone));
        assert!(a.workspaces.contains_key(&2));
        assert_eq!(
            a.status.as_deref(),
            Some("workspace 2: a before_close hook kept 1 pane, 1 closed")
        );
    }

    #[test]
    fn ctrl_x_in_the_switcher_closes_the_selected_one_without_going_there() {
        let mut a = shells("switcher", "");
        a.run_action(Action::NewPane);
        let x = open_on(&mut a, 7, None);
        a.run_action(Action::WorkspaceSwitcher);
        let p = a.picker.as_mut().unwrap();
        p.selected = p
            .visible()
            .iter()
            .position(|it| it.target == crate::picker::Target::Workspace(7))
            .unwrap();
        press(&mut a, 'x', crossterm::event::KeyModifiers::CONTROL);
        assert!(a.picker.is_none());
        assert!(!a.panes.contains_key(&x));
        assert_eq!(a.current, 1);
    }

    #[test]
    fn nothing_to_close_and_the_scratchpad_say_so() {
        let mut a = app();
        a.current = 1;
        a.run_action("close_workspace 9".parse().unwrap());
        assert_eq!(
            a.status.as_deref(),
            Some("workspace 9 has nothing to close")
        );
        a.close_workspace_number(SCRATCHPAD);
        assert!(a.status.as_deref().unwrap().contains("scratchpad"));
        a.scratch_shown = true;
        a.run_action(Action::CloseWorkspace(None));
        assert!(a.status.as_deref().unwrap().contains("scratchpad"));
    }

    #[test]
    fn a_named_empty_workspace_closes_to_nothing() {
        let mut a = app();
        tile(&mut a, 1, 1);
        a.current = 1;
        a.workspaces.entry(8).or_default().name = Some("later".into());
        a.run_action("close_workspace 8".parse().unwrap());
        assert!(!a.workspaces.contains_key(&8));
        assert_eq!(a.status.as_deref(), Some("workspace 8 closed"));
    }

    #[test]
    fn many_programs_are_said_as_a_short_list() {
        let w = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(say_list(&w(&["nvim"])), "nvim");
        assert_eq!(say_list(&w(&["nvim", "cargo"])), "nvim and cargo");
        assert_eq!(say_list(&w(&["a", "b", "c"])), "a, b and c");
        assert_eq!(
            say_list(&w(&["a", "b", "c", "d", "e"])),
            "a, b, c and 2 more"
        );
    }
}
