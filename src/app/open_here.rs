//! The window manager's side of opening a far file here (DESIGN.md,
//! "Opening a far file here") and of downloading one ("Downloading a far
//! file here"): `ranma.open_here` and `ranma.download_here`, the requests a
//! ranma in a pane sends, and passing them on up. The fetching is
//! `crate::fetch`, on a thread of its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::App;
use crate::fetch::{self, Job, Want};
use crate::layout::PaneId;
use crate::nestbar;
use crate::pane::AppEvent;
use crate::toast::Level;

/// How soon after a key or a click passed to a ranma in a pane its request
/// must come. Longer than `paste_image`'s, since a ranma in the middle of a
/// chain fetches the file before it asks on up.
const ASKED_WITHIN: Duration = Duration::from_secs(35);

/// A file on its way: what to do with it when it is here.
pub(super) struct PendingOpen {
    pub id: u64,
    pub want: Want,
    /// Ask the ranma around this one to open it, rather than opening it here.
    pub forward: bool,
    pub cancel: Arc<AtomicBool>,
}

impl App {
    /// `ranma.open_here(path)`: a file of this machine, opened on the machine
    /// at the keyboard. Inside another ranma that is the outermost one's to
    /// do, and it fetches the file first.
    pub(super) fn open_here(&mut self, path: String) {
        self.carry_here(path, Want::Open);
    }

    /// `ranma.download_here(path)`: a file of this machine, kept in the
    /// Downloads folder of the machine at the keyboard, which then opens.
    pub(super) fn download_here(&mut self, path: String) {
        self.carry_here(path, Want::Download);
    }

    fn carry_here(&mut self, path: String, want: Want) {
        if self.bar_yielded() {
            self.ask_outer(&path, want);
            return;
        }
        if self.client_remote {
            self.toast(
                format!(
                    "{}: this terminal came over ssh with no ranma around it, so there is no screen here to open it on",
                    verb(want)
                ),
                Level::Urgent,
                None,
            );
            return;
        }
        self.start_open(path, None, false, want);
    }

    fn ask_outer(&mut self, path: &str, want: Want) {
        let (since, osc, what) = match want {
            Want::Open => (
                nestbar::OPEN_HERE_SINCE,
                nestbar::open_here_osc(path),
                "open files",
            ),
            Want::Download => (
                nestbar::DOWNLOAD_HERE_SINCE,
                nestbar::download_here_osc(path),
                "download files",
            ),
        };
        if self.outer_v >= since {
            self.host_out.push(osc);
        } else {
            self.toast(
                format!(
                    "{}: the ranma on the machine you are typing at is too old to {what}; upgrade that one, then attach here again, since its version is read when a terminal attaches",
                    verb(want)
                ),
                Level::Urgent,
                None,
            );
        }
    }

    /// A ranma in pane `id` asks to open a file of its machine. Heard only
    /// from a pane that runs a ranma and was typed or clicked into a moment
    /// ago: anything else printing the sequence would have files opened here.
    pub(super) fn open_here_asked(&mut self, id: PaneId, path: String) {
        self.carry_asked(id, path, Want::Open);
    }

    /// A ranma in pane `id` asks to download a file of its machine here,
    /// heard on the same terms as `open_here_asked`: printed out of the blue
    /// it would put files in Downloads.
    pub(super) fn download_here_asked(&mut self, id: PaneId, path: String) {
        self.carry_asked(id, path, Want::Download);
    }

    fn carry_asked(&mut self, id: PaneId, path: String, want: Want) {
        let recent = self
            .passed_key
            .is_some_and(|(p, at)| p == id && at.elapsed() < ASKED_WITHIN);
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        if !recent || !pane.hosts_ranma() {
            return;
        }
        let ssh = pane.ssh_argv();
        // Still not the outermost: fetch it here, then ask on up with the
        // path here, as an upload chains the other way.
        self.start_open(path, ssh, self.bar_yielded(), want);
    }

    fn start_open(&mut self, path: String, ssh: Option<Vec<String>>, forward: bool, want: Want) {
        if let Some(p) = &self.pending_open {
            p.cancel.store(true, Ordering::Relaxed);
        }
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        if let Some(host) = ssh
            .as_ref()
            .and_then(|a| crate::pane::ssh_destination(a.iter().skip(1).map(String::as_str)))
        {
            self.toast(
                format!("fetching {name} from {host}…"),
                Level::Normal,
                Some(Duration::from_secs(3)),
            );
        }
        self.open_seq += 1;
        let id = self.open_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Job {
            path,
            ssh,
            want,
            kinds: self.config.settings.open_here_kinds.clone(),
            last: !forward,
            cancel: cancel.clone(),
        };
        self.pending_open = Some(PendingOpen {
            id,
            want,
            forward,
            cancel,
        });
        let tx = self.tx.clone();
        let _ = std::thread::Builder::new()
            .name("open-here".into())
            .spawn(move || {
                let result = fetch::work(&job);
                let _ = tx.send(AppEvent::Fetched { id, result });
            });
    }

    /// The thread answered. An answer for a file another one replaced is
    /// dropped.
    pub(super) fn fetched(&mut self, id: u64, result: Result<std::path::PathBuf, String>) {
        if !self.pending_open.as_ref().is_some_and(|p| p.id == id) {
            return;
        }
        let Some(p) = self.pending_open.take() else {
            return;
        };
        match result {
            Err(why) => self.toast(format!("{}: {why}", verb(p.want)), Level::Urgent, None),
            Ok(here) if p.forward => {
                if self.bar_yielded() {
                    self.ask_outer(&here.to_string_lossy(), p.want);
                }
            }
            Ok(here) if p.want == Want::Download => {
                self.toast(
                    format!("downloaded to {}", home_short(&here)),
                    Level::Normal,
                    None,
                );
            }
            Ok(_) => {}
        }
        self.dirty = true;
    }
}

/// The Lua call a message about `want` is from.
fn verb(want: Want) -> &'static str {
    match want {
        Want::Open => "open_here",
        Want::Download => "download_here",
    }
}

/// A path with the home folder as `~`.
fn home_short(p: &std::path::Path) -> String {
    match dirs::home_dir().and_then(|h| p.strip_prefix(h).ok().map(|r| r.to_path_buf())) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}
