//! `pane:watch(pattern, fn)`: a plugin hears when a regex newly matches on a
//! pane's screen (DESIGN.md, "Watching a pane's screen").
//!
//! It stays off the PTY path. Output only marks the pane for a look, and the
//! look happens at most every [`WATCH_LOOK`], over the screen's rows alone
//! (never the scrollback), in the app's own loop. A pane with no watch is
//! never looked at. A watched pane out of sight gets its wakeups back at
//! each look, so a hidden agent's prompt is still seen, at most ten times a
//! second while it prints.

use std::time::{Duration, Instant};

use mlua::Function;

use super::App;
use crate::layout::PaneId;
use crate::linesearch::Pattern;
use crate::panetext;

/// How long after output a watched pane is looked at: what arrives within it
/// is one look.
pub(super) const WATCH_LOOK: Duration = Duration::from_millis(100);

pub(super) struct Watch {
    pane: PaneId,
    regex: Pattern,
    f: std::rc::Rc<mlua::RegistryKey>,
    /// The rows matched at the last look, by text, how many of each.
    seen: panetext::SeenRows,
}

impl App {
    pub(super) fn add_watch(
        &mut self,
        id: u64,
        pane: PaneId,
        pattern: &str,
        f: std::rc::Rc<mlua::RegistryKey>,
    ) -> Result<(), String> {
        if !self.panes.contains_key(&pane) {
            return Err(format!("no pane {pane}"));
        }
        if self.watches.len() >= crate::luapane::MAX_WATCHES {
            return Err(format!(
                "pane:watch: {} watches already",
                crate::luapane::MAX_WATCHES
            ));
        }
        let regex = Pattern::new(pattern).map_err(|e| format!("pane:watch: {e}"))?;
        self.watches.insert(
            id,
            Watch {
                pane,
                regex,
                f,
                seen: Default::default(),
            },
        );
        // A first look now: a match already on screen is news too.
        self.watch_pending.insert(pane);
        self.watch_due = Some(Instant::now());
        Ok(())
    }

    pub(super) fn unwatch(&mut self, id: u64) {
        self.watches.remove(&id);
    }

    /// A pane printed: if something watches it, look at it soon.
    pub(super) fn watch_output(&mut self, pane: PaneId) {
        if self.watches.values().any(|w| w.pane == pane) {
            self.watch_pending.insert(pane);
            if self.watch_due.is_none() {
                self.watch_due = Some(Instant::now() + WATCH_LOOK);
            }
        }
    }

    /// A command started in the pane: what its watches saw belongs to the
    /// last run, and the same line printed again by this one is news.
    pub(super) fn rewatch(&mut self, pane: PaneId) {
        let mut any = false;
        for w in self.watches.values_mut().filter(|w| w.pane == pane) {
            w.seen.clear();
            any = true;
        }
        if any {
            self.watch_pending.insert(pane);
            if self.watch_due.is_none() {
                self.watch_due = Some(Instant::now() + WATCH_LOOK);
            }
        }
    }

    pub(super) fn forget_watches(&mut self, pane: PaneId) {
        self.watches.retain(|_, w| w.pane != pane);
        self.watch_pending.remove(&pane);
    }

    /// Look at the panes that printed, and call each watch whose pattern
    /// newly matches.
    pub(super) fn look(&mut self, now: Instant) {
        if self.watch_due.is_none_or(|t| t > now) {
            return;
        }
        self.watch_due = None;
        let pending: Vec<PaneId> = self.watch_pending.drain().collect();
        let mut calls: Vec<(std::rc::Rc<mlua::RegistryKey>, PaneId, panetext::Seen)> = Vec::new();
        for pane in pending {
            let Some(p) = self.panes.get(&pane) else {
                continue;
            };
            {
                let term = p.term.lock();
                for w in self.watches.values_mut().filter(|w| w.pane == pane) {
                    let now = panetext::screen_matches(&term, &w.regex);
                    for s in panetext::new_matches(&w.seen, &now) {
                        calls.push((w.f.clone(), pane, s));
                    }
                    w.seen = panetext::seen_rows(&now);
                }
            }
            // Out of sight, a pane sends one wakeup and then none until it is
            // drawn: ask for the next, so the watch keeps seeing it.
            if !self.visible.contains(&pane) {
                p.drawn();
            }
        }
        for (f, pane, s) in calls {
            let Ok(f) = self.config.lua.registry_value::<Function>(&f) else {
                continue;
            };
            self.call_lua(|lua| {
                let t = lua.create_table()?;
                t.set("pane", pane)?;
                t.set("line", s.line)?;
                t.set("col", s.col)?;
                t.set("text", s.text)?;
                t.set("row", s.row)?;
                f.call::<()>(t)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing;

    /// A watch whose function counts its calls in the Lua global `seen`, and
    /// keeps the last row's text in `last`.
    fn counting(a: &App) -> std::rc::Rc<mlua::RegistryKey> {
        let lua = &a.config.lua;
        lua.load("seen = 0").exec().unwrap();
        let f: mlua::Function = lua
            .load("function(m) seen = seen + 1; last = m.text end")
            .eval()
            .unwrap();
        std::rc::Rc::new(lua.create_registry_value(f).unwrap())
    }

    fn seen(a: &App) -> i64 {
        a.config.lua.globals().get("seen").unwrap()
    }

    #[test]
    fn a_watch_hears_each_new_match_once() {
        let (mut a, _events) = testing::app(None);
        let id = testing::open_showing(&mut a, r"printf 'proceed?\n'; exec cat", "proceed?");
        let f = counting(&a);
        let e = a.add_watch(1, 99, "x", f.clone()).unwrap_err();
        assert_eq!(e, "no pane 99");
        let e = a.add_watch(1, id, "(", f.clone()).unwrap_err();
        assert!(e.starts_with("pane:watch:"), "{e}");

        // A match already on screen is news at the first look.
        a.add_watch(1, id, r"proceed\?", f.clone()).unwrap();
        a.look(Instant::now());
        assert_eq!(seen(&a), 1);
        let last: String = a.config.lua.globals().get("last").unwrap();
        assert_eq!(last, "proceed?");
        // Nothing printed, nothing looked at.
        a.look(Instant::now() + WATCH_LOOK * 2);
        assert_eq!(seen(&a), 1);

        // The same text printed again, on rows of its own, is news: the
        // tty's echo and cat's.
        let input = crate::ipc::SendInput::Text("proceed?\n".into());
        a.send_input(id, &input).unwrap();
        assert!(testing::eventually(|| testing::screen(&a, id)
            .matches("proceed?")
            .count()
            == 3));
        a.watch_output(id);
        // Not before WATCH_LOOK has passed: what prints within it is one look.
        a.look(Instant::now());
        assert_eq!(seen(&a), 1);
        a.look(Instant::now() + WATCH_LOOK * 2);
        assert_eq!(seen(&a), 3);

        // A new command: what was seen belongs to the last run.
        a.rewatch(id);
        a.look(Instant::now() + WATCH_LOOK * 2);
        assert_eq!(seen(&a), 6);
        // Unwatched, or the pane forgotten: silence.
        a.unwatch(1);
        a.rewatch(id);
        a.watch_output(id);
        a.look(Instant::now() + WATCH_LOOK * 2);
        assert_eq!(seen(&a), 6);
        a.add_watch(2, id, "proceed", f).unwrap();
        a.forget_watches(id);
        a.look(Instant::now() + WATCH_LOOK * 2);
        assert_eq!(seen(&a), 6);
    }
}
