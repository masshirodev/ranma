//! The toast a transfer keeps up while it runs (DESIGN.md, "A transfer shows
//! how far it has got"): an upload of a paste (`paste`) or a file fetched
//! from across an ssh (`open_here`). It stays until the transfer ends, its
//! bar moved from the transfer's meter a few times a second, and then
//! becomes what happened: the same toast, so the stack does not jump.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::App;
use crate::paste::Meter;
use crate::toast::{Level, Spec};

/// How often a running transfer's bar moves: smooth enough to read as
/// moving, rare enough that a drawing costs nothing.
pub(super) const TICK: Duration = Duration::from_millis(200);

/// How long the toast saying a transfer went well stays: long enough to
/// see, short, since what it did is already on the screen.
pub(super) const DONE_FOR: Duration = Duration::from_secs(2);

impl App {
    /// A toast that stays while a transfer runs, with an empty bar under
    /// `text` and `detail` (what keys do meanwhile) under that. Its id.
    pub(super) fn transfer_toast(&mut self, text: String, detail: Option<String>) -> u64 {
        let now = Instant::now();
        let id = self
            .toasts
            .push_spec(
                Spec {
                    source: None,
                    text,
                    icon: None,
                    detail,
                    level: Level::Normal,
                    progress: Some(Meter::default().progress()),
                },
                // A day stands in for "until it ends": it ends long before.
                Duration::from_secs(86_400),
                now,
            )
            .unwrap_or(0);
        self.transfer_due.get_or_insert(now + TICK);
        self.dirty = true;
        id
    }

    /// The meters of the transfers running, with their toasts.
    fn transfers(&self) -> Vec<(u64, Arc<Meter>)> {
        let paste = self
            .pending_paste
            .as_ref()
            .and_then(|p| Some((p.toast?, p.meter.clone())));
        let open = self
            .pending_open
            .as_ref()
            .and_then(|p| Some((p.toast?, p.meter.clone())));
        paste.into_iter().chain(open).collect()
    }

    /// Move each running transfer's bar to where its meter is, and come
    /// back in a [`TICK`] while one runs.
    pub(super) fn transfer_tick(&mut self, now: Instant) {
        let running = self.transfers();
        for (id, meter) in &running {
            let p = meter.progress();
            if self
                .toasts
                .iter()
                .any(|t| t.id == *id && t.progress != Some(p))
            {
                self.toasts.set_progress(*id, Some(p));
                self.dirty = true;
            }
        }
        self.transfer_due = (!running.is_empty()).then_some(now + TICK);
    }

    /// A transfer ended: its toast says `text`, in place, with no bar, for
    /// `timeout` (the toasts' own when `None`). A toast already dismissed,
    /// or one never put up, is pushed again, but only when it is worth
    /// interrupting for: `push_anew`.
    pub(super) fn end_transfer_toast(
        &mut self,
        toast: Option<u64>,
        text: String,
        level: Level,
        timeout: Option<Duration>,
        push_anew: bool,
    ) {
        let timeout = timeout.unwrap_or(self.config.settings.toast_timeout);
        let now = Instant::now();
        let spec = Spec {
            source: None,
            text,
            icon: None,
            detail: None,
            level,
            progress: None,
        };
        let replaced = toast.is_some_and(|id| self.toasts.replace(id, spec.clone(), timeout, now));
        if !replaced && push_anew {
            self.toasts.push_spec(spec, timeout, now);
        }
        self.dirty = true;
    }

    /// A transfer ended with nothing to say: its toast goes.
    pub(super) fn drop_transfer_toast(&mut self, toast: Option<u64>) {
        if let Some(id) = toast {
            self.toasts.dismiss(id);
            self.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use super::super::{open_here, paste, testing};
    use crate::pane::AppEvent;
    use crate::toast::{Level, Part, Progress};

    fn uploading(a: &mut super::App, meter: &Arc<crate::paste::Meter>) -> u64 {
        let toast = a.transfer_toast("uploading to vps".into(), Some("Esc cancels".into()));
        a.paste_seq = 1;
        a.pending_paste = Some(paste::PendingPaste {
            id: 1,
            pane: 1,
            fallback: String::new(),
            held: Vec::new(),
            cancel: Default::default(),
            meter: meter.clone(),
            toast: Some(toast),
            host: Some("vps".into()),
        });
        toast
    }

    fn only(a: &super::App) -> &crate::toast::Toast {
        assert_eq!(a.toasts.len(), 1);
        a.toasts.iter().next().unwrap()
    }

    /// An upload's toast stays while it runs, its bar following the meter,
    /// and becomes the toast saying it went: the same one, in place.
    #[test]
    fn an_upload_shows_how_far_it_has_got_until_it_ends() {
        let (mut a, _events) = testing::app(None);
        let meter = Arc::new(crate::paste::Meter::default());
        let id = uploading(&mut a, &meter);
        assert_eq!(
            only(&a).progress,
            Some(Progress {
                done: 0,
                total: None
            })
        );
        assert!(a.transfer_due.is_some(), "the bar moves on its own");
        assert!(
            !a.toasts
                .expire(Instant::now() + std::time::Duration::from_secs(3600)),
            "it stays while the upload runs, however long"
        );
        meter.set_total(1000);
        meter.add(400);
        let now = Instant::now();
        a.transfer_tick(now);
        assert_eq!(
            only(&a).progress,
            Some(Progress {
                done: 400,
                total: Some(1000)
            })
        );
        assert_eq!(a.transfer_due, Some(now + super::TICK));
        let lines = &a.toast_layout()[0].2;
        let bar = lines.iter().find(|l| l.part == Part::Bar).unwrap();
        assert!(bar.text.contains(" 40%"), "{bar:?}");
        assert!(lines.iter().any(|l| l.text == "Esc cancels"));

        a.handle(AppEvent::Pasted {
            id: 1,
            result: Ok("/tmp/x.png".into()),
        });
        let t = only(&a);
        assert_eq!((t.id, t.text.as_str()), (id, "uploaded to vps"));
        assert_eq!((t.progress, &t.detail), (None, &None));
        assert_eq!(t.timeout, super::DONE_FOR);
        // Nothing runs: the ticks stop.
        a.transfer_tick(Instant::now());
        assert_eq!(a.transfer_due, None);
    }

    /// A failed upload says why in its own toast, urgent; one the owner
    /// dismissed meanwhile comes back to say it.
    #[test]
    fn a_failed_upload_says_why_where_it_showed_progress() {
        let (mut a, _events) = testing::app(None);
        let meter = Arc::new(crate::paste::Meter::default());
        let id = uploading(&mut a, &meter);
        a.handle(AppEvent::Pasted {
            id: 1,
            result: Err("could not reach vps".into()),
        });
        let t = only(&a);
        assert_eq!(t.id, id);
        assert_eq!(t.text, "paste: could not reach vps");
        assert_eq!(t.level, Level::Urgent);

        let id = uploading(&mut a, &meter);
        a.toasts = Default::default();
        a.handle(AppEvent::Pasted {
            id: 1,
            result: Err("cancelled".into()),
        });
        assert_ne!(only(&a).id, id, "pushed anew");
        assert_eq!(only(&a).text, "paste: cancelled");
    }

    /// A download's toast becomes the one saying where it went; an open's
    /// goes, since the viewer says it came.
    #[test]
    fn a_download_ends_in_its_own_toast() {
        let (mut a, _events) = testing::app(None);
        let start = |a: &mut super::App, id: u64, want| {
            let toast = a.transfer_toast(format!("downloading {id} from vps"), None);
            a.pending_open = Some(open_here::PendingOpen {
                id,
                want,
                forward: false,
                from: Some("vps".into()),
                cancel: Default::default(),
                meter: Default::default(),
                toast: Some(toast),
            });
            toast
        };
        let id = start(&mut a, 1, crate::fetch::Want::Download);
        a.handle(AppEvent::Fetched {
            id: 1,
            result: Ok(crate::fetch::Fetched {
                path: "/somewhere/a.pdf".into(),
                ask: None,
            }),
        });
        assert_eq!(only(&a).id, id);
        assert_eq!(only(&a).text, "downloaded to /somewhere/a.pdf");
        assert_eq!(only(&a).progress, None);

        a.toasts = Default::default();
        start(&mut a, 2, crate::fetch::Want::Open);
        a.handle(AppEvent::Fetched {
            id: 2,
            result: Ok(crate::fetch::Fetched {
                path: "/tmp/a.png".into(),
                ask: None,
            }),
        });
        assert!(a.toasts.is_empty(), "the viewer says it came");
    }
}
