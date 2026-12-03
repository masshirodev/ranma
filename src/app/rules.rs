//! Window rules: float, size or send a pane somewhere when its command or title
//! matches. Command rules apply when an `exec` pane opens; title rules apply the
//! first time a pane's title matches, once per pane and rule, so a program that
//! keeps setting its title is not moved again and again.

use super::{App, SCRATCHPAD};
use crate::config::Rule;
use crate::layout::{PaneId, Placement};

/// Whose badges a rule's are, beside plugins'.
pub(super) const RULES_OWNER: &str = "rules";

impl App {
    /// `opening`: the pane is new, and `open_pane_with` has already floated
    /// it where a rule says to.
    pub(super) fn apply_command_rules(&mut self, id: PaneId, command: &str, opening: bool) {
        let rules: Vec<(usize, Rule)> = self
            .config
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.matches_command(command))
            .map(|(i, r)| {
                let mut r = r.clone();
                if opening {
                    r.float = false;
                }
                (i, r)
            })
            .collect();
        for (i, r) in rules {
            self.rules_applied.insert((id, i));
            self.apply_rule(id, &r);
        }
    }

    pub(super) fn apply_title_rules(&mut self, id: PaneId, title: &str) {
        let rules: Vec<(usize, Rule)> = self
            .config
            .rules
            .iter()
            .enumerate()
            .filter(|(i, r)| r.matches_title(title) && !self.rules_applied.contains(&(id, *i)))
            .map(|(i, r)| (i, r.clone()))
            .collect();
        for (i, r) in rules {
            self.rules_applied.insert((id, i));
            self.apply_rule(id, &r);
        }
    }

    /// Rules on what runs in a pane (`program`, `cwd`, `host`), checked
    /// where the bar reads the panes' programs: after output or a key, at
    /// most every 500 ms. Only panes some such rule has not matched yet are
    /// read, and nothing at all without such rules.
    pub(super) fn apply_late_rules(&mut self) {
        let late: Vec<usize> = (0..self.config.rules.len())
            .filter(|i| self.config.rules[*i].is_late())
            .collect();
        if late.is_empty() {
            return;
        }
        let home = dirs::home_dir();
        let ids: Vec<PaneId> = self.workspaces.values().flat_map(|ws| ws.panes()).collect();
        for id in ids {
            let pending: Vec<usize> = late
                .iter()
                .copied()
                .filter(|i| !self.rules_applied.contains(&(id, *i)))
                .collect();
            if pending.is_empty() {
                continue;
            }
            let Some(p) = self.panes.get(&id) else {
                continue;
            };
            let wants = |f: fn(&Rule) -> bool| pending.iter().any(|i| f(&self.config.rules[*i]));
            let program = wants(|r| r.program.is_some())
                .then(|| p.program())
                .flatten();
            let cwd = wants(|r| r.cwd.is_some())
                .then(|| p.cwd())
                .flatten()
                .map(|c| crate::layouts::tilde(&c, home.as_deref()));
            let host = wants(|r| r.host.is_some())
                .then(|| p.ssh_host().or_else(|| p.inner_host().map(str::to_string)))
                .flatten();
            let title = p.label().to_string();
            let matched: Vec<(usize, Rule)> = pending
                .into_iter()
                .filter(|i| {
                    self.config.rules[*i].matches_late(
                        &title,
                        program.as_deref(),
                        cwd.as_deref(),
                        host.as_deref(),
                    )
                })
                .map(|i| (i, self.config.rules[i].clone()))
                .collect();
            for (i, r) in matched {
                self.rules_applied.insert((id, i));
                self.apply_rule(id, &r);
            }
        }
    }

    /// Lay `table` over the pane's own looks, key by key: the later wins.
    pub(super) fn style_pane(&mut self, id: PaneId, table: toml::Table) {
        let mut merged = self
            .pane_looks
            .remove(&id)
            .map(|(t, _)| t)
            .unwrap_or_default();
        crate::theme::merge_into(&mut merged, table);
        // Checked as each part was given; a merge of good parts is good.
        if let Ok(looks) = crate::theme::PaneLooks::from_table(&merged) {
            self.pane_looks.insert(id, (merged, looks));
        }
        self.dirty = true;
    }

    /// The theme a pane is drawn with: the theme (with the session's
    /// accent), and its own looks over it when it has any.
    pub fn pane_theme(&self, id: PaneId) -> Option<crate::theme::Theme> {
        let (_, looks) = self.pane_looks.get(&id)?;
        let mut base = self.config.theme.clone();
        base.colors = self.colors().into_owned();
        Some(looks.over(&base))
    }

    fn apply_rule(&mut self, id: PaneId, rule: &Rule) {
        if let Some(t) = &rule.style {
            self.style_pane(id, t.clone());
        }
        if let Some(name) = &rule.name {
            self.rename_pane(id, name);
        }
        if let Some(b) = &rule.badge {
            let owner = RULES_OWNER.to_string();
            if !self.badge_owners.contains(&owner) {
                self.badge_owners.push(owner.clone());
            }
            let list = self.badges.entry(id).or_default();
            list.retain(|(o, _)| *o != owner);
            list.push((owner, b.clone()));
            self.dirty = true;
        }
        // Rules act on panes of the shown session; the scratchpad keeps its own
        // tiling (it is already a floating layer).
        let Some(n) = self.locate(id).filter(|n| *n != SCRATCHPAD) else {
            return;
        };
        if rule.float {
            let area = self.workspace_area();
            let (pw, ph) = rule.size.unwrap_or((60, 60));
            let ws = self.ws_mut(n);
            if ws.tree.remove(id) {
                let r = ws.cascade(area, pw, ph);
                ws.floating.push((id, r));
            } else if let Some(r) = ws.float_rect_mut(id) {
                *r = area.centered(pw, ph);
            }
            if ws.focused.is_none() {
                ws.focused = Some(id);
            }
        }
        if let Some(target) = rule.workspace
            && target != n
        {
            self.move_pane_to(id, target, !rule.silent);
        }
        if let Some(name) = &rule.group {
            self.join_named_group(id, name);
        }
        self.relayout();
    }

    /// Tab `id` into the group called `name` in its workspace (a pane a rule
    /// put there that is still in a group), or start that group with it.
    /// A floating pane is tiled first: a group is part of the tiling.
    fn join_named_group(&mut self, id: PaneId, name: &str) {
        let Some(n) = self.locate(id).filter(|n| *n != SCRATCHPAD) else {
            return;
        };
        let member = self
            .pane_groups
            .iter()
            .filter(|(p, g)| **p != id && g.as_str() == name)
            .map(|(p, _)| *p)
            .find(|p| {
                self.locate(*p) == Some(n)
                    && self
                        .workspaces
                        .get(&n)
                        .is_some_and(|w| w.tree.is_grouped(*p))
            });
        let ws = self.ws_mut(n);
        let floated = ws.floating.iter().any(|(p, _)| *p == id);
        ws.floating.retain(|(p, _)| *p != id);
        match member {
            Some(m) => {
                ws.tree.remove(id);
                if !ws.tree.join_group(id, m) {
                    ws.tree.insert(id, Some(m), None, Placement::Dwindle);
                }
            }
            None => {
                if floated {
                    let f = ws.focused.filter(|f| *f != id);
                    ws.tree.insert(id, f, None, Placement::Dwindle);
                }
                ws.tree.group_alone(id);
            }
        }
        self.pane_groups.insert(id, name.to_string());
    }

    /// Toggle floating on a pane, remembering where it floated: a pane floated
    /// again returns to that spot instead of the centre.
    pub(super) fn toggle_floating_pane(&mut self, id: PaneId) {
        let area = self.workspace_area();
        let gap = self.config.theme.gaps.inner;
        let ws = self.active_mut();
        let floated = match ws.take(id) {
            Some(None) => {
                let cascade = ws.cascade(area, 60, 60);
                let r = ws
                    .float_memory
                    .remove(&id)
                    .map(|r| r.clamp_into(area))
                    .unwrap_or(cascade);
                ws.floating.push((id, r));
                ws.focused = Some(id);
                Some(true)
            }
            Some(Some(r)) => {
                ws.float_memory.insert(id, r);
                // Tile it next to whatever it was floating over, so it lands where
                // the eye already is.
                let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
                let under = ws
                    .tree
                    .layout(area, gap)
                    .into_iter()
                    .find(|(_, t)| t.contains(cx, cy));
                ws.tree.insert(
                    id,
                    under.map(|(p, _)| p),
                    under.map(|(_, t)| t),
                    Placement::Dwindle,
                );
                ws.focused = Some(id);
                Some(false)
            }
            None => None,
        };
        self.relayout();
        if let Some(floating) = floated {
            self.emit(crate::config::Event::FloatChange, |t| {
                t.set("pane", id)?;
                t.set("floating", floating)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Rect;

    fn app(user: &str) -> App {
        let config = crate::config::load_from(None, None, Some(user)).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.layouts_dir = None;
        for id in [1, 2] {
            let ws = a.workspaces.get_mut(&1).unwrap();
            ws.tree.insert(id, None, None, Placement::Dwindle);
            ws.focused = Some(id);
        }
        a
    }

    #[test]
    fn a_title_rule_applies_once_per_pane_and_rule() {
        let mut a = app(
            r#"ranma.rule { title = "*NVIM*", workspace = 2, silent = true, badge = { "N", "nvim" } }"#,
        );
        a.apply_title_rules(1, "zsh");
        assert_eq!(a.locate(1), Some(1), "no match, no move");
        a.apply_title_rules(2, "main.rs - NVIM");
        assert_eq!(a.locate(2), Some(2));
        assert_eq!(a.current, 1, "silent: the view stays");
        let badges = &a.badges[&2];
        assert_eq!(badges.len(), 1);
        assert_eq!(badges[0].0, RULES_OWNER);
        assert_eq!(badges[0].1.word, "nvim");
        assert!(a.badge_owners.iter().any(|o| o == RULES_OWNER));
        // Moved back by hand, a title set again does not move it again.
        a.move_pane_to(2, 1, false);
        a.apply_title_rules(2, "other.rs - NVIM");
        assert_eq!(a.locate(2), Some(1));
    }

    #[test]
    fn a_rule_that_is_not_silent_follows_the_pane() {
        let mut a = app(r#"ranma.rule { title = "logs", workspace = 3 }"#);
        a.apply_title_rules(2, "logs");
        assert_eq!((a.locate(2), a.current), (Some(3), 3));
    }

    #[test]
    fn floating_rules_float_and_size_in_the_order_written() {
        // The first floats it at the default size; the second, matching
        // too, sizes the pane that is now floating, in the middle.
        let mut a = app(r#"ranma.rule { title = "h*", float = true }
               ranma.rule { title = "ht*", size = { 50, 40 } }"#);
        a.apply_title_rules(2, "htop");
        let area = a.workspace_area();
        let ws = &a.workspaces[&1];
        assert!(ws.is_floating(2) && !ws.tree.contains(2));
        let r = ws.floating.iter().find(|(p, _)| *p == 2).unwrap().1;
        assert_eq!(r, area.centered(50, 40));
        assert_eq!(ws.focused, Some(2));
    }

    #[test]
    fn a_command_rule_on_a_pane_opening_leaves_the_floating_to_the_opener() {
        let mut a = app(r#"ranma.rule { command = "htop*", float = true, name = "top" }"#);
        // Opening: open_pane_with has floated it already; the rest applies.
        a.apply_command_rules(2, "htop -d 5", true);
        assert!(!a.workspaces[&1].is_floating(2));
        a.apply_command_rules(1, "htop", false);
        assert!(a.workspaces[&1].is_floating(1));
    }

    #[test]
    fn a_pane_floated_again_returns_where_it_last_floated() {
        let mut a = app("");
        a.workspaces.get_mut(&1).unwrap().focused = Some(2);
        a.toggle_floating_pane(2);
        let ws = &a.workspaces[&1];
        assert!(ws.is_floating(2));
        // Moved by hand, tiled, floated again: back to the moved spot.
        let moved = Rect::new(5, 4, 30, 10);
        *a.workspaces.get_mut(&1).unwrap().float_rect_mut(2).unwrap() = moved;
        a.toggle_floating_pane(2);
        let ws = &a.workspaces[&1];
        assert!(!ws.is_floating(2) && ws.tree.contains(2), "tiled again");
        a.toggle_floating_pane(2);
        let ws = &a.workspaces[&1];
        assert_eq!(
            ws.floating.iter().find(|(p, _)| *p == 2).map(|f| f.1),
            Some(moved)
        );
        // A pane that is not there changes nothing.
        a.toggle_floating_pane(99);
        assert_eq!(a.workspaces[&1].floating.len(), 1);
    }

    /// A rule on the program runs where the bar reads programs, on a pane
    /// with a process, once that process is seen; and only once.
    #[test]
    fn a_program_rule_applies_once_the_program_runs() {
        let config = crate::config::load_from(
            None,
            None,
            Some(r#"ranma.rule { program = "cat", name = "kitten" }"#),
        )
        .unwrap();
        let (tx, _events) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.layouts_dir = None;
        let (reply, answer) = std::sync::mpsc::channel();
        let spec = crate::ipc::OpenSpec {
            command: Some("cat".into()),
            ..Default::default()
        };
        a.answer(crate::ipc::Query::Open(spec), reply);
        let id: PaneId = answer.recv().unwrap().unwrap().trim().parse().unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while a.panes[&id].label() != "kitten" && std::time::Instant::now() < end {
            a.apply_late_rules();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(a.panes[&id].label(), "kitten");
        // Renamed by hand, it keeps the new name: the rule has had its turn.
        a.rename_pane(id, "mine");
        a.apply_late_rules();
        assert_eq!(a.panes[&id].label(), "mine");
    }
}
