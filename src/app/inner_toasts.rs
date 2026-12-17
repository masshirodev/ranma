//! Toasts across nested ranmas (DESIGN.md, "Toasts from a nested ranma go
//! in the outer's stack"). A ranma inside another sends every toast it has
//! up to the outer (`nestbar::toasts_osc`) instead of drawing them: two
//! ranmas each stacking in their own corner drew one's toasts over the
//! other's. The outer keeps one toast of its own per inner toast, remade
//! when the inner's changes, and passes a click on it back down.

use std::time::{Duration, Instant};

use super::App;
use crate::layout::PaneId;
use crate::nestbar::{self, WireToast};
use crate::toast::{Level, Spec};

impl App {
    /// This ranma's toasts go to the one around it rather than on its own
    /// screen: one answered, and speaks toasts.
    pub fn toasts_forwarded(&self) -> bool {
        self.bar_yielded() && self.outer_v >= nestbar::TOASTS_SINCE
    }

    /// Send this ranma's toasts outward when they changed, and let go of
    /// the copies of inner ranmas that are gone. Called once per round of
    /// events, beside `report_outward`.
    pub fn toasts_outward(&mut self) {
        self.prune_inner_toasts();
        if !self.toasts_forwarded() {
            self.last_toasts_sent = None;
            return;
        }
        let roles = &self.config.theme.roles;
        let mut list: Vec<WireToast> = self
            .toasts
            .iter()
            .map(|t| WireToast {
                id: t.id,
                text: t.text.clone(),
                source: t.source.clone(),
                icon: t.icon.as_ref().and_then(|i| {
                    nestbar::to_wire(&[crate::bar::Piece::new(i.text.clone(), i.style)], roles)
                        .pop()
                }),
                detail: t.detail.clone(),
                urgent: t.level == Level::Urgent,
                ms: t.timeout.as_millis() as u64,
                progress: t.progress,
            })
            .collect();
        // An outer drops an OSC past its reader's limit whole: details go
        // first, as they do on a short screen.
        if nestbar::toasts_osc(&list).len() > crate::osc::MAX {
            list.iter_mut().for_each(|w| w.detail = None);
        }
        while nestbar::toasts_osc(&list).len() > crate::osc::MAX && !list.is_empty() {
            list.remove(0);
        }
        if self.last_toasts_sent.as_ref() != Some(&list) {
            self.host_out.push(nestbar::toasts_osc(&list));
            self.last_toasts_sent = Some(list);
        }
    }

    /// The ranma in pane `pane` sent the toasts it has up: show each in
    /// this ranma's stack, remake the ones that changed, and let go of the
    /// ones it no longer has. Heard only from a pane that runs a ranma.
    pub(super) fn inner_toasts_came(&mut self, pane: PaneId, json: &str) {
        let Some(p) = self.panes.get(&pane).filter(|p| p.hosts_ranma()) else {
            return;
        };
        let Some(list) = nestbar::toasts_in(json) else {
            return;
        };
        let host = p.inner_host().map(str::to_string);
        let now = Instant::now();
        let before = self.inner_toasts.remove(&pane).unwrap_or_default();
        let mut kept: Vec<(WireToast, u64)> = Vec::new();
        for w in list.into_iter().rev().take(crate::toast::MAX_SHOWN).rev() {
            let spec = Spec {
                source: w.source.clone().or_else(|| host.clone()),
                text: w.text.clone(),
                icon: w.icon.as_ref().map(|i| {
                    let p =
                        &nestbar::from_wire(std::slice::from_ref(i), &self.config.theme.roles)[0];
                    crate::toast::Icon {
                        text: p.text.clone(),
                        style: p.style,
                    }
                }),
                detail: w.detail.clone(),
                level: if w.urgent {
                    Level::Urgent
                } else {
                    Level::Normal
                },
                progress: w.progress,
            };
            let timeout = Duration::from_millis(w.ms);
            let id = match before.iter().find(|(p, _)| p.id == w.id) {
                // The same as before: left as it is, even if it was
                // dismissed or ran out here meanwhile.
                Some((p, id)) if *p == w => Some(*id),
                // Only its bar moved: moved here too, but one dismissed
                // here is not brought back for a bar.
                Some((p, id)) if same_but_progress(p, &w) => {
                    self.toasts.set_progress(*id, w.progress);
                    Some(*id)
                }
                // Something else changed (a transfer ended, a job failed):
                // news again, so shown again if it went.
                Some((_, id)) if self.toasts.replace(*id, spec.clone(), timeout, now) => Some(*id),
                _ => self.toasts.push_spec(spec, timeout, now),
            };
            if let Some(id) = id {
                kept.push((w, id));
            }
        }
        for (w, id) in &before {
            if !kept.iter().any(|(k, _)| k.id == w.id) {
                self.toasts.expire_soon(*id, now);
            }
        }
        if !kept.is_empty() {
            self.inner_toasts.insert(pane, kept);
        }
        self.dirty = true;
    }

    /// Let go of the copies whose pane closed or no longer runs a ranma: a
    /// ranma that ended mid-upload never says its toast is done.
    fn prune_inner_toasts(&mut self) {
        let gone: Vec<PaneId> = self
            .inner_toasts
            .keys()
            .copied()
            .filter(|id| !self.panes.get(id).is_some_and(|p| p.hosts_ranma()))
            .collect();
        let now = Instant::now();
        for pane in gone {
            for (_, id) in self.inner_toasts.remove(&pane).unwrap_or_default() {
                self.toasts.expire_soon(id, now);
                self.dirty = true;
            }
        }
    }

    /// A toast was clicked, here or (passed down) in the ranma around
    /// this one: it goes, and runs what its sender gave for a click. A copy
    /// of an inner ranma's toast passes the click down to that ranma.
    pub(super) fn click_toast(&mut self, id: u64) {
        self.update_toast_clicked(id);
        self.toasts.dismiss(id);
        self.dirty = true;
        let inner = self.inner_toasts.iter().find_map(|(pane, list)| {
            list.iter()
                .find(|(_, t)| *t == id)
                .map(|(w, _)| (*pane, w.id))
        });
        if let Some((pane, inner_id)) = inner
            && let Some(token) = self
                .reports
                .get(&pane)
                .map(|r| r.click_token.clone())
                .filter(|t| !t.is_empty())
            && let Some(p) = self.panes.get(&pane)
        {
            p.write(nestbar::toast_click_paste(&token, inner_id));
        }
        if let Some(key) = self.toast_clicks.remove(&id) {
            self.call_lua(|lua| lua.registry_value::<mlua::Function>(&key)?.call::<()>(()));
        }
    }
}

/// Whether two sendings of one toast differ in its bar alone.
fn same_but_progress(a: &WireToast, b: &WireToast) -> bool {
    WireToast {
        progress: None,
        ..a.clone()
    } == WireToast {
        progress: None,
        ..b.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::super::testing;
    use crate::nestbar::{self, WireToast};
    use crate::toast::{Level, Progress};

    fn wire(id: u64, text: &str) -> WireToast {
        WireToast {
            id,
            text: text.into(),
            source: None,
            icon: None,
            detail: None,
            urgent: false,
            ms: 5000,
            progress: None,
        }
    }

    fn sent(list: &[WireToast]) -> String {
        serde_json::to_string(list).unwrap()
    }

    /// Under an outer that speaks toasts, an inner ranma draws none: it
    /// sends them up, again only when they change. Under an older one it
    /// draws them itself, as it always did.
    #[test]
    fn an_inner_ranma_sends_its_toasts_up_instead_of_drawing_them() {
        let (mut a, _events) = testing::app(None);
        a.set_outer(Some(nestbar::TOASTS_SINCE - 1));
        a.toast("built", Level::Normal, None);
        assert!(!a.toasts_forwarded());
        assert_eq!(a.toast_layout().len(), 1);
        a.toasts_outward();
        assert!(a.host_out.is_empty());

        a.set_outer(Some(nestbar::TOASTS_SINCE));
        assert!(a.toast_layout().is_empty(), "the outer draws them");
        a.toasts_outward();
        let id = a.toasts.last_id();
        let mut want = wire(id, "built");
        want.ms = a.config.settings.toast_timeout.as_millis() as u64;
        assert_eq!(
            a.host_out,
            [nestbar::toasts_osc(std::slice::from_ref(&want))]
        );
        a.host_out.clear();
        a.toasts_outward();
        assert!(a.host_out.is_empty(), "nothing changed");
        a.toasts.set_progress(
            id,
            Some(Progress {
                done: 1,
                total: Some(2),
            }),
        );
        a.toasts_outward();
        assert_eq!(a.host_out.len(), 1, "a bar that moved goes again");
        // A terminal attaching afresh is sent them afresh.
        a.host_out.clear();
        a.set_outer(Some(nestbar::TOASTS_SINCE));
        a.toasts_outward();
        assert_eq!(a.host_out.len(), 1);
    }

    /// The outer shows an inner's toasts in its own stack, named after the
    /// inner's host, moves a bar without bringing back one dismissed, shows
    /// one again when what it says changes, lets go of the ones the inner
    /// dropped, and passes a click on one down to the inner with its token.
    #[test]
    fn the_outer_stacks_an_inner_ranmas_toasts_and_passes_clicks_down() {
        let (mut a, events) = testing::app(None);
        let dir = std::env::temp_dir().join(format!("ranma-inner-toasts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let typed = dir.join("typed");
        // As a ranma inside announces itself, then reads what it is sent.
        let pane = testing::open(
            &mut a,
            &format!(
                "printf '\\033]2;{}@vps · zsh\\007'; stty raw -echo; exec cat > '{}'",
                crate::pane::NESTED_MARKER,
                typed.display()
            ),
        );
        testing::pump(&mut a, &events, |a| a.panes[&pane].hosts_ranma());
        let report = format!(r#"{{"v":{},"click_token":"t0k"}}"#, nestbar::PROTOCOL);
        a.reports
            .insert(pane, nestbar::Report::parse(&report).unwrap());
        a.toast("the outer's own", Level::Normal, None);

        let mut up = wire(7, "uploading to pc");
        up.progress = Some(Progress {
            done: 0,
            total: Some(10),
        });
        a.inner_toasts_came(pane, &sent(&[wire(6, "built"), up.clone()]));
        let shown: Vec<(Option<&str>, &str)> = a
            .toast_layout()
            .iter()
            .map(|(t, _, _)| (t.source.as_deref(), t.text.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (Some("vps"), "uploading to pc"),
                (Some("vps"), "built"),
                (None, "the outer's own"),
            ],
            "one stack, the newest on top"
        );
        let copy =
            |a: &super::App, text: &str| a.toasts.iter().find(|t| t.text == text).map(|t| t.id);
        let up_id = copy(&a, "uploading to pc").unwrap();

        // The bar moves in place.
        up.progress = Some(Progress {
            done: 5,
            total: Some(10),
        });
        a.inner_toasts_came(pane, &sent(&[wire(6, "built"), up.clone()]));
        assert_eq!(copy(&a, "uploading to pc"), Some(up_id));
        assert_eq!(
            a.toasts.iter().find(|t| t.id == up_id).unwrap().progress,
            up.progress
        );

        // Dismissed here: the bar moving does not bring it back...
        a.click_toast(up_id);
        up.progress = Some(Progress {
            done: 8,
            total: Some(10),
        });
        a.inner_toasts_came(pane, &sent(&[wire(6, "built"), up.clone()]));
        assert_eq!(copy(&a, "uploading to pc"), None);
        // ...but what it ends saying does.
        let mut done = wire(7, "uploaded to pc");
        done.urgent = true;
        a.inner_toasts_came(pane, &sent(&[wire(6, "built"), done]));
        let done_id = copy(&a, "uploaded to pc").unwrap();
        assert_eq!(
            a.toasts.iter().find(|t| t.id == done_id).unwrap().level,
            Level::Urgent
        );

        // One the inner no longer has goes here too.
        let built = copy(&a, "built").unwrap();
        a.inner_toasts_came(pane, &sent(&[wire(7, "uploaded to pc")]));
        a.toasts.expire(Instant::now() + Duration::from_millis(1));
        assert!(!a.toasts.contains(built));

        // The click on up_id went down as the inner's id, with its token.
        assert!(
            testing::eventually(
                || std::fs::read_to_string(&typed).is_ok_and(|t| t.contains("ranma-toast t0k 7"))
            ),
            "{:?}",
            std::fs::read_to_string(&typed)
        );

        // The pane closes: its copies go with it.
        a.close_pane(pane);
        a.toasts_outward();
        a.toasts.expire(Instant::now() + Duration::from_millis(1));
        assert!(!a.toasts.contains(done_id));
        assert!(a.inner_toasts.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only a pane that runs a ranma is heard: anything else printing the
    /// sequence would put toasts up here.
    #[test]
    fn toasts_from_a_pane_with_no_ranma_are_not_heard() {
        let (mut a, _events) = testing::app(None);
        let pane = testing::open(&mut a, "sleep 5");
        a.inner_toasts_came(pane, &sent(&[wire(1, "hi")]));
        assert!(a.toasts.is_empty());
    }

    /// An outer's click on its copy, passed down, clicks the inner's own
    /// toast; a paste without this ranma's token is typed as usual.
    #[test]
    fn a_click_passed_down_clicks_the_toast_it_names() {
        let (mut a, _events) = testing::app(None);
        a.toast("built", Level::Normal, None);
        let id = a.toasts.last_id();
        let token = a.own_report().click_token;
        a.handle_input(crossterm::event::Event::Paste(format!(
            "ranma-toast nottoken {id}"
        )));
        assert!(a.toasts.contains(id));
        a.handle_input(crossterm::event::Event::Paste(format!(
            "ranma-toast {token} {id}"
        )));
        assert!(!a.toasts.contains(id));
    }
}
