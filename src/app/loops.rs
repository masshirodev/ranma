//! A server shown inside itself through another machine (DESIGN.md, "A server
//! shown inside itself over ssh"), found by the marks of its terminals.
//!
//! Every terminal attached to a server has a random mark. A server writes to
//! each one that is inside a ranma its own mark and those its panes carry
//! (`nestbar::terminals_osc`), so a mark travels outward through every ranma
//! that shows it. One of its own coming out of one of its own panes means
//! that terminal is drawn inside this very server.

use super::App;
use crate::layout::PaneId;
use crate::nestbar;
use crate::picker::Kind;

impl App {
    /// The ranma in a pane says which terminals it is shown on, and which it
    /// shows: the whole list each time.
    pub(super) fn terminals_came(&mut self, pane: PaneId, json: &str) {
        if let Some(list) = nestbar::terminals_in(json) {
            if self.inner_terminals.get(&pane) != Some(&list) {
                crate::journal::info(format!(
                    "pane {pane} says which terminals its ranma is shown on and shows: {}",
                    nestbar::short_marks(&list)
                ));
            }
            self.inner_terminals.insert(pane, list);
        }
    }

    /// The marks a pane carries: none once its ranma has gone, as with its
    /// report (`report_of`).
    fn terminals_of(&self, pane: PaneId) -> &[String] {
        if !self.panes.get(&pane).is_some_and(|p| p.hosts_ranma()) {
            return &[];
        }
        self.inner_terminals.get(&pane).map_or(&[], Vec::as_slice)
    }

    /// The pane the terminal with this mark is shown in, if any.
    pub(super) fn pane_showing(&self, mark: &str) -> Option<PaneId> {
        self.inner_terminals
            .keys()
            .copied()
            .filter(|p| self.terminals_of(*p).iter().any(|m| m == mark))
            .min()
    }

    /// The pane that carried this mark but is not taken for a ranma's now, so
    /// `pane_showing` passes it over: said in the log, since a loop missed
    /// that way looks like no loop at all.
    pub(super) fn pane_passed_over(&self, mark: &str) -> Option<PaneId> {
        self.inner_terminals
            .iter()
            .filter(|(p, list)| {
                list.iter().any(|m| m == mark)
                    && self.panes.get(p).is_some_and(|p| !p.hosts_ranma())
            })
            .map(|(p, _)| *p)
            .min()
    }

    /// What a terminal with this mark is told: its own mark (none for a
    /// standalone ranma, which nothing attaches to), then every one the
    /// panes carry. Sorted, so only a change differs, and each once, so the
    /// list settles however the ranmas are nested.
    pub(super) fn terminals_for(&self, own: Option<&str>) -> Vec<String> {
        let mut inner: Vec<String> = self
            .inner_terminals
            .keys()
            .flat_map(|p| self.terminals_of(*p))
            .filter(|m| Some(m.as_str()) != own)
            .cloned()
            .collect();
        inner.sort_unstable();
        inner.dedup();
        own.map(str::to_string)
            .into_iter()
            .chain(inner)
            .take(nestbar::TERMINALS_MAX)
            .collect()
    }

    /// `pane 27 (ssh work)`.
    fn loop_label(&self, pane: PaneId) -> String {
        match self.panes.get(&pane).and_then(|p| p.ssh_host()) {
            Some(h) => format!("pane {pane} (ssh {h})"),
            None => format!("pane {pane}"),
        }
    }

    /// Ask which end of the loop through `pane` goes, once: not over another
    /// picker, whose keys are being typed. The event loop asks again each
    /// round while the loop is there, so it comes up when that one closes.
    pub(super) fn ask_loop(&mut self, pane: PaneId) {
        if self.picker.is_some() {
            return;
        }
        let label = self.loop_label(pane);
        crate::journal::info(format!(
            "a loop: {label} shows this server inside itself; its terminal is held until answered"
        ));
        // Its answers are the footer's (`pickerspec`).
        let last = if self.panes.len() == 1 {
            "; it is the last pane, so closing it quits ranma"
        } else {
            ""
        };
        self.picker = Some(crate::picker::Picker::question(
            Kind::ConfirmLoop(pane),
            "a loop",
            format!("{label} shows this server inside itself{last}"),
        ));
        self.dirty = true;
    }

    /// The loop is gone without an answer (its pane closed, the far side
    /// left): so is the question.
    pub(super) fn drop_loop_question(&mut self) {
        if matches!(
            self.picker.as_ref().map(|p| &p.kind),
            Some(Kind::ConfirmLoop(_))
        ) {
            self.close_picker();
        }
    }

    /// The question's answer: close the pane here, as `close_pane` does, or
    /// have the event loop disconnect the far side. A `before_close` hook that
    /// keeps the pane leaves only the second.
    pub(super) fn loop_answered(&mut self, pane: PaneId, local: bool) {
        if local && self.close_allowed(pane) {
            crate::journal::info(format!("stopped a loop: closed {}", self.loop_label(pane)));
            self.remember_closed(pane);
            self.close_pane(pane);
        } else {
            self.loop_cut = Some(pane);
        }
    }

    /// Whether the answer was to disconnect the far side of `pane`.
    pub(super) fn loop_cut(&self, pane: PaneId) -> bool {
        self.loop_cut == Some(pane)
    }

    /// A terminal shown in `pane` was sent away: say so here, and return
    /// what its own screen says.
    pub(super) fn loop_stopped(&mut self, server: &str, pane: PaneId) -> String {
        let label = self.loop_label(pane);
        crate::journal::info(format!(
            "stopped a loop: detached the terminal showing this server in its own {label}"
        ));
        self.toast(
            format!("stopped a loop: {label} was showing this server inside itself"),
            crate::toast::Level::Urgent,
            Some(std::time::Duration::from_secs(10)),
        );
        format!("detached: this terminal was shown inside server {server} itself, a loop")
    }

    /// A standalone ranma passes on what its panes carry, so a loop that
    /// goes through one is still found. A server does it per terminal (`run`).
    pub(super) fn terminals_outward(&mut self) {
        if !self.client_outer {
            return;
        }
        let list = self.terminals_for(None);
        if self.terminals_sent != list {
            self.host_out.push(nestbar::terminals_osc(&list));
            self.terminals_sent = list;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing;
    use super::*;

    /// A pane announcing itself as a ranma does, until its shell is typed into.
    fn ranma_pane(
        a: &mut App,
        events: &std::sync::mpsc::Receiver<crate::pane::AppEvent>,
    ) -> PaneId {
        let pane = testing::open(
            a,
            &format!(
                "printf '\\033]2;{}@work · zsh\\007'; read x; printf '\\033]2;zsh\\007'; exec cat",
                crate::pane::NESTED_MARKER
            ),
        );
        testing::pump(a, events, |a| a.panes[&pane].hosts_ranma());
        pane
    }

    fn json(marks: &[&str]) -> String {
        serde_json::to_string(marks).unwrap()
    }

    #[test]
    fn a_terminal_shown_in_a_pane_is_found_until_the_ranma_there_ends() {
        let (mut a, events) = testing::app(None);
        let pane = ranma_pane(&mut a, &events);
        assert_eq!(a.pane_showing("mine"), None);
        a.terminals_came(pane, &json(&["theirs", "mine"]));
        assert_eq!(a.pane_showing("mine"), Some(pane));
        assert_eq!(a.pane_showing("another"), None);
        // Not a list: what it said before stands.
        a.terminals_came(pane, "{}");
        assert_eq!(a.pane_showing("mine"), Some(pane));
        // The list is whole each time.
        a.terminals_came(pane, &json(&["theirs"]));
        assert_eq!(a.pane_showing("mine"), None);
        a.terminals_came(pane, &json(&["mine"]));
        assert_eq!(a.pane_passed_over("mine"), None);
        // The ranma ends and its shell shows again: nothing is left behind.
        a.panes[&pane].write(b"\n".to_vec());
        testing::pump(&mut a, &events, |a| !a.panes[&pane].hosts_ranma());
        assert_eq!(a.pane_showing("mine"), None);
        assert_eq!(a.pane_passed_over("mine"), Some(pane));
        assert_eq!(a.terminals_for(Some("own")), ["own"]);
    }

    #[test]
    fn a_terminal_is_told_its_own_mark_and_those_the_panes_carry_once() {
        let (mut a, events) = testing::app(None);
        let (p, q) = (ranma_pane(&mut a, &events), ranma_pane(&mut a, &events));
        a.terminals_came(p, &json(&["c", "a", "own"]));
        a.terminals_came(q, &json(&["b", "a"]));
        assert_eq!(a.terminals_for(Some("own")), ["own", "a", "b", "c"]);
        assert_eq!(a.terminals_for(None), ["a", "b", "c", "own"]);
        a.close_pane(p);
        assert_eq!(a.terminals_for(None), ["a", "b"]);
    }

    #[test]
    fn a_standalone_ranma_passes_the_marks_on_when_they_change() {
        let (mut a, events) = testing::app(None);
        let pane = ranma_pane(&mut a, &events);
        a.terminals_came(pane, &json(&["x"]));
        a.host_out.clear();
        a.terminals_outward();
        assert!(a.host_out.is_empty(), "a plain terminal is sent nothing");
        a.set_outer(Some(nestbar::PROTOCOL));
        a.terminals_outward();
        a.terminals_outward();
        assert_eq!(a.host_out, [nestbar::terminals_osc(&["x".into()])]);
    }

    #[test]
    fn the_question_waits_for_another_picker_and_goes_with_the_loop() {
        let (mut a, events) = testing::app(None);
        let pane = ranma_pane(&mut a, &events);
        a.confirm_quit();
        a.ask_loop(pane);
        assert_eq!(a.picker.as_ref().unwrap().kind, Kind::ConfirmQuit);
        a.drop_loop_question();
        assert!(a.picker.is_some(), "not the loop's to close");
        a.close_picker();
        a.ask_loop(pane);
        assert_eq!(a.picker.as_ref().unwrap().kind, Kind::ConfirmLoop(pane));
        let text = a.picker.as_ref().unwrap().message.clone().unwrap();
        assert!(text.contains("quits ranma"), "{text}");
        a.drop_loop_question();
        assert!(a.picker.is_none());
    }

    #[test]
    fn a_hook_that_keeps_the_pane_has_the_far_side_disconnected() {
        let (mut a, events) = testing::app(Some(
            "ranma.on('before_close', function() return false end)",
        ));
        let pane = ranma_pane(&mut a, &events);
        a.loop_answered(pane, true);
        assert!(a.panes.contains_key(&pane));
        assert!(a.loop_cut(pane));
    }

    #[test]
    fn a_stopped_loop_is_said_on_both_sides() {
        let (mut a, events) = testing::app(None);
        let pane = ranma_pane(&mut a, &events);
        let why = a.loop_stopped("1", pane);
        assert!(why.contains("inside server 1 itself"), "{why}");
        assert!(
            a.toasts
                .iter()
                .any(|t| t.text.contains("stopped a loop")
                    && t.text.contains(&format!("pane {pane}")))
        );
    }
}
