//! The window manager's side of pasting files into a pane that runs ssh
//! (DESIGN.md, "Pasting files into a pane that runs ssh"): when a paste
//! uploads, the input held meanwhile, cancelling, and typing the answer. The
//! reading and uploading are `crate::paste`, on a thread of their own.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};

use super::App;
use crate::input;
use crate::layout::PaneId;
use crate::nestbar;
use crate::pane::AppEvent;
use crate::paste::{self, Job, Source};

/// Input held while one is held back by an upload: more is a stuck paste,
/// not typing, and is dropped.
const HELD_MAX: usize = 4096;

/// How soon after a key passed to a ranma in a pane its `paste_image` request
/// must come: over ssh it is a round trip, never seconds.
const ASKED_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);

/// A paste on its way: what it types into which pane, and the keys typed
/// meanwhile, sent after it so they cannot land first.
pub(super) struct PendingPaste {
    pub id: u64,
    pub pane: PaneId,
    /// Typed if the upload fails or is cancelled: the paste as it came.
    pub fallback: String,
    pub held: Vec<Event>,
    pub cancel: Arc<AtomicBool>,
    /// How far the upload has got, for the toast's bar.
    pub meter: Arc<paste::Meter>,
    /// The toast saying it uploads, while it does: only an upload across
    /// ssh has one, since a local paste is over at once.
    pub toast: Option<u64>,
    /// Where it goes, for the toast that says it went.
    pub host: Option<String>,
}

impl App {
    /// A paste from the terminal. One that is nothing but paths of files
    /// here (a file dragged onto the terminal arrives this way), into a pane
    /// running ssh and nothing else, goes over first; the rest is typed.
    pub(super) fn paste(&mut self, text: String) {
        if self.config.settings.paste_upload
            && self.typing_targets().len() == 1
            && let Some(pane) = self.focused()
            && let Some(ssh) = self.focused_pane().and_then(|p| p.ssh_argv())
            && let Some(named) = paste::paths(&text, paste::wsl(), |p| p.is_file())
        {
            return self.start_paste(pane, Source::Files(named), Some(ssh), text);
        }
        self.typed(|modes| Some(input::encode_paste(&text, modes)));
    }

    /// `paste_image`: the files copied on the clipboard, else its image,
    /// uploaded when the pane runs ssh.
    /// Inside another ranma it is that one's to do, since the clipboard is on
    /// the machine at the keyboard: the path comes back as a paste.
    pub(super) fn paste_image(&mut self) {
        let Some(pane) = self.focused() else {
            self.status = Some("paste_image: no pane to paste into".into());
            return;
        };
        if self.bar_yielded() {
            self.host_out.push(nestbar::PASTE_IMAGE.as_bytes().to_vec());
            return;
        }
        self.paste_image_into(pane);
    }

    /// A ranma in pane `id` asked for `paste_image`. Heard only from a pane
    /// that runs a ranma and was typed into a moment ago: anything printing
    /// the sequence otherwise would be sent the clipboard's files.
    pub(super) fn paste_image_asked(&mut self, id: PaneId) {
        let recent = self
            .passed_key
            .is_some_and(|(p, at)| p == id && at.elapsed() < ASKED_WITHIN);
        if !recent || !self.panes.get(&id).is_some_and(|p| p.hosts_ranma()) {
            return;
        }
        // Still not the outermost: on up, and the path comes back down.
        if self.bar_yielded() {
            self.host_out.push(nestbar::PASTE_IMAGE.as_bytes().to_vec());
            return;
        }
        self.paste_image_into(id);
    }

    fn paste_image_into(&mut self, pane: PaneId) {
        let custom = self.config.settings.paste_image_command.as_deref();
        let Some(clip) = paste::clipboard(custom, paste::wsl(), cfg!(target_os = "macos"), |v| {
            std::env::var(v).ok()
        }) else {
            self.status =
                Some("paste_image: no WSL, Wayland or X11 here; set paste.image_command".into());
            return;
        };
        let ssh = self.panes.get(&pane).and_then(|p| p.ssh_argv());
        self.start_paste(pane, Source::Clipboard(clip), ssh, String::new());
    }

    fn start_paste(
        &mut self,
        pane: PaneId,
        source: Source,
        ssh: Option<Vec<String>>,
        fallback: String,
    ) {
        // One upload per pane: a second would race the first's path. Its
        // own keys and pastes are held behind the first anyway; this is a
        // `paste_image` asked for again there.
        if self.pending_pastes.iter().any(|p| p.pane == pane) {
            self.status = Some("this pane's paste is still uploading (Esc cancels it)".into());
            return;
        }
        let host = ssh
            .as_ref()
            .and_then(|a| crate::pane::ssh_destination(a.iter().skip(1).map(String::as_str)));
        let toast = host.as_ref().map(|host| {
            self.transfer_toast(format!("uploading to {host}"), Some("Esc cancels".into()))
        });
        self.paste_seq += 1;
        let id = self.paste_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        let meter = Arc::new(paste::Meter::default());
        let job = Job {
            source,
            ssh,
            cancel: cancel.clone(),
            meter: meter.clone(),
        };
        self.pending_pastes.push(PendingPaste {
            id,
            pane,
            fallback,
            held: Vec::new(),
            cancel,
            meter,
            toast,
            host,
        });
        let tx = self.tx.clone();
        let _ = std::thread::Builder::new()
            .name("paste".into())
            .spawn(move || {
                let result = paste::work(&job);
                let _ = tx.send(AppEvent::Pasted { id, result });
            });
    }

    /// While a paste uploads, what would be typed into its pane waits for
    /// it, so nothing lands before the path, and Esc typed there cancels it.
    /// Everything else goes on as usual: other panes, other workspaces, the
    /// leader, WM mode and global binds, so the upload holds up only the
    /// pane it is for. Returns whether the event was taken.
    pub(super) fn hold_for_paste(&mut self, ev: &Event) -> bool {
        let Some(at) = self
            .pending_pastes
            .iter()
            .position(|p| self.types_into(p.pane, ev))
        else {
            return false;
        };
        let p = &mut self.pending_pastes[at];
        match ev {
            Event::Key(k) if k.kind == KeyEventKind::Release => true,
            Event::Key(k) if k.code == KeyCode::Esc && k.modifiers == KeyModifiers::NONE => {
                p.cancel.store(true, Ordering::Relaxed);
                let id = p.id;
                self.finish_paste(id, Err("cancelled".into()));
                true
            }
            _ => {
                if p.held.len() < HELD_MAX {
                    p.held.push(ev.clone());
                }
                true
            }
        }
    }

    /// Whether `ev` would be typed into pane `id`: a key or a paste with
    /// the typing there, that ranma does not take for itself (the leaders, a
    /// global bind, a key in WM mode). A key passed through to a ranma in
    /// that pane counts: it goes down the same stream the path does.
    fn types_into(&self, id: PaneId, ev: &Event) -> bool {
        if self.mode != super::Mode::Normal || !self.typing_targets().contains(&id) {
            return false;
        }
        let key = match ev {
            Event::Paste(_) => return true,
            Event::Key(k) => k,
            _ => return false,
        };
        let Some(chord) = input::chord_of(key) else {
            return true;
        };
        let settings = &self.config.settings;
        if chord == settings.outer_leader {
            // Down to an engaged ranma inside, or this one's WM mode.
            return self.passes_through() && self.focused_pane().is_some_and(|p| p.inner_engaged());
        }
        if self.passes_through() {
            return true;
        }
        chord != settings.leader && !self.config.global_binds.contains_key(&chord)
    }

    /// The thread answered. An answer for a paste that was cancelled is late
    /// and dropped.
    pub(super) fn pasted(&mut self, id: u64, result: Result<String, String>) {
        self.finish_paste(id, result);
    }

    /// Type the path (or the paste as it came, saying why), then what was
    /// typed meanwhile.
    fn finish_paste(&mut self, id: u64, result: Result<String, String>) {
        let Some(at) = self.pending_pastes.iter().position(|p| p.id == id) else {
            return;
        };
        let p = self.pending_pastes.remove(at);
        let text = match result {
            Ok(path) => {
                let host = p.host.as_deref().unwrap_or("the far side");
                self.end_transfer_toast(
                    p.toast,
                    format!("uploaded to {host}"),
                    crate::toast::Level::Normal,
                    Some(super::transfer::DONE_FOR),
                    false,
                );
                path
            }
            Err(why) => {
                self.end_transfer_toast(
                    p.toast,
                    format!("paste: {why}"),
                    crate::toast::Level::Urgent,
                    None,
                    true,
                );
                p.fallback
            }
        };
        if !text.is_empty()
            && let Some(pane) = self.panes.get(&p.pane)
        {
            pane.scroll_to_bottom();
            pane.write(input::encode_paste(&text, pane.modes()));
        }
        self.dirty = true;
        // What was held was on its way to that pane. Where the typing still
        // goes there, it goes through as usual (a paste of paths uploads,
        // synced panes get it too); where focus has moved on, it goes
        // straight to that pane, not to wherever the focus is now.
        for ev in p.held {
            if self.typing_targets().contains(&p.pane) {
                self.handle_input(ev);
                continue;
            }
            let Some(pane) = self.panes.get(&p.pane) else {
                continue;
            };
            let bytes = match &ev {
                Event::Key(k) => input::encode_key(k, pane.modes()),
                Event::Paste(t) => Some(input::encode_paste(t, pane.modes())),
                _ => None,
            };
            if let Some(b) = bytes {
                pane.write(b);
            }
        }
    }

    /// Before an upgrade: an upload is not carried over, so its paste is typed
    /// as it came.
    pub(super) fn abandon_paste(&mut self) {
        let ids: Vec<u64> = self.pending_pastes.iter().map(|p| p.id).collect();
        for id in ids {
            if let Some(p) = self.pending_pastes.iter().find(|p| p.id == id) {
                p.cancel.store(true, Ordering::Relaxed);
            }
            self.finish_paste(id, Err("interrupted by an upgrade".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    use super::super::{App, testing};
    use super::PendingPaste;
    use crate::layout::PaneId;
    use crate::pane::AppEvent;

    /// A pane that writes what it is sent, raw, to a file of its own.
    fn recording(a: &mut App, dir: &Path, name: &str) -> (PaneId, PathBuf) {
        let file = dir.join(name);
        std::fs::write(&file, b"").unwrap();
        let id = testing::open(
            a,
            &format!("stty raw -echo; exec cat > '{}'", file.display()),
        );
        (id, file)
    }

    fn got(file: &Path) -> String {
        std::fs::read_to_string(file).unwrap_or_default()
    }

    fn uploading(a: &mut App, id: u64, pane: PaneId) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        a.pending_pastes.push(PendingPaste {
            id,
            pane,
            fallback: String::new(),
            held: Vec::new(),
            cancel: cancel.clone(),
            meter: Default::default(),
            toast: None,
            host: None,
        });
        cancel
    }

    fn key(a: &mut App, code: KeyCode, mods: KeyModifiers) {
        a.handle_input(Event::Key(KeyEvent::new(code, mods)));
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ranma-app-paste-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An upload holds up only its own pane: typing into another goes
    /// through at once, Esc there is that pane's, and moving away and back
    /// works. The path lands in the pane it was for, and what was typed
    /// there meanwhile after it, even with the focus elsewhere by then.
    #[test]
    fn an_upload_holds_up_only_the_pane_it_is_for() {
        let dir = scratch("only");
        let (mut a, _events) = testing::app(None);
        let (first, first_file) = recording(&mut a, &dir, "first");
        let (second, second_file) = recording(&mut a, &dir, "second");
        a.focus(first);
        let cancel = uploading(&mut a, 1, first);

        key(&mut a, KeyCode::Char('x'), KeyModifiers::NONE);
        assert_eq!(
            a.pending_pastes[0].held.len(),
            1,
            "typed into its pane: held"
        );

        a.focus(second);
        key(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
        key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
        assert!(
            !cancel.load(Ordering::Relaxed),
            "Esc in another pane is that pane's"
        );
        assert!(
            testing::eventually(|| got(&second_file) == "y\x1b"),
            "{:?}",
            got(&second_file)
        );
        assert_eq!(a.pending_pastes[0].held.len(), 1);

        a.handle(AppEvent::Pasted {
            id: 1,
            result: Ok("/far/a.png".into()),
        });
        assert!(a.pending_pastes.is_empty());
        assert!(
            testing::eventually(|| got(&first_file).ends_with("/far/a.pngx")),
            "the path, then what was held, in the pane it was for: {:?}",
            got(&first_file)
        );
        assert_eq!(
            got(&second_file),
            "y\x1b",
            "nothing of it where the focus is"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ranma's own keys are never held: the leader (and so WM mode, where
    /// workspaces change) and a global bind still work in the pane that
    /// waits. Esc typed there cancels it.
    #[test]
    fn ranmas_own_keys_are_not_held_and_esc_there_cancels() {
        let dir = scratch("own");
        let (mut a, _events) = testing::app(None);
        let (pane, _) = recording(&mut a, &dir, "p");
        a.focus(pane);
        let cancel = uploading(&mut a, 1, pane);
        key(&mut a, KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert_eq!(a.mode, super::super::Mode::Wm, "the leader is ranma's");
        key(&mut a, KeyCode::Char('2'), KeyModifiers::NONE);
        assert_eq!(a.current_workspace(), 2, "and so is a workspace switch");
        assert!(a.pending_pastes[0].held.is_empty());
        a.switch_workspace(1);
        a.mode = super::super::Mode::Normal;
        a.focus(pane);
        key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
        assert!(cancel.load(Ordering::Relaxed));
        assert!(a.pending_pastes.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two panes upload at once, each with its own keys held; one pane
    /// uploads one paste at a time.
    #[test]
    fn two_panes_upload_at_once() {
        let dir = scratch("two");
        let (mut a, _events) = testing::app(None);
        let (first, first_file) = recording(&mut a, &dir, "first");
        let (second, second_file) = recording(&mut a, &dir, "second");
        uploading(&mut a, 1, first);
        uploading(&mut a, 2, second);
        a.focus(first);
        key(&mut a, KeyCode::Char('a'), KeyModifiers::NONE);
        a.focus(second);
        key(&mut a, KeyCode::Char('b'), KeyModifiers::NONE);
        assert_eq!(
            a.pending_pastes
                .iter()
                .map(|p| p.held.len())
                .collect::<Vec<_>>(),
            [1, 1]
        );
        a.handle(AppEvent::Pasted {
            id: 2,
            result: Ok("/far/2".into()),
        });
        a.handle(AppEvent::Pasted {
            id: 1,
            result: Ok("/far/1".into()),
        });
        assert!(testing::eventually(|| got(&first_file).ends_with("/far/1a")));
        assert!(testing::eventually(
            || got(&second_file).ends_with("/far/2b")
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
