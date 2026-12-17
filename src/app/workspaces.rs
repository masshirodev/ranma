//! Moving whole workspaces within a session: swapping two (which moves one
//! to a free number) and merging one into another (DESIGN.md, "Whole
//! workspaces move as one").

use super::{App, SCRATCHPAD};
use crate::action::WorkspaceTarget;

impl App {
    /// The workspace these act on, or why there is none: the scratchpad is
    /// a layer over the workspaces, not one of the numbered row.
    fn shown_numbered(&mut self, what: &str) -> Option<u8> {
        if self.scratch_shown || self.current == SCRATCHPAD {
            self.status = Some(format!("{what}: the scratchpad has no number to move"));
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
        ] {
            assert_eq!(line.parse::<Action>().unwrap().to_string(), line);
        }
    }
}
