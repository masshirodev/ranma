//! What tests of the app share: an `App` on the built-in defaults, and panes
//! with real processes behind them, opened the way `ranma open` opens them.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use super::App;
use crate::ipc::{OpenSpec, Query};
use crate::layout::PaneId;
use crate::pane::AppEvent;

/// An 80×24 app on the built-in defaults and `user`'s config, with the
/// receiver of its events: held, since panes' threads send there. Never the
/// user's saved layouts.
pub(super) fn app(user: Option<&str>) -> (App, Receiver<AppEvent>) {
    let config = crate::config::load_from(None, None, user).unwrap();
    let (tx, events) = std::sync::mpsc::channel();
    let mut a = App::new(config, tx, 80, 24);
    a.layouts_dir = None;
    a.config_dir = None;
    (a, events)
}

/// Open a pane running `command` (by `sh -c`), focused; its id.
pub(super) fn open(a: &mut App, command: &str) -> PaneId {
    let (reply, answer) = std::sync::mpsc::channel();
    let spec = OpenSpec {
        command: Some(command.into()),
        ..Default::default()
    };
    a.answer(Query::Open(spec), reply);
    answer.recv().unwrap().unwrap().trim().parse().unwrap()
}

/// Poll `f` until it holds, for what a pane's process does on its own
/// thread; false after five seconds.
pub(super) fn eventually(mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

/// The pane's screen, as `ranma capture` gives it.
pub(super) fn screen(a: &App, id: PaneId) -> String {
    a.capture(id, 0).unwrap()
}

/// Open a pane running `command` and wait until its screen holds `text`.
pub(super) fn open_showing(a: &mut App, command: &str, text: &str) -> PaneId {
    let id = open(a, command);
    assert!(
        eventually(|| screen(a, id).contains(text)),
        "{text:?} never showed: {:?}",
        screen(a, id)
    );
    id
}

/// Hand the app the events its panes send until `done` holds; fails after
/// five seconds.
pub(super) fn pump(a: &mut App, events: &Receiver<AppEvent>, done: impl Fn(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done(a) {
        let left = end.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "timed out");
        if let Ok(ev) = events.recv_timeout(left.min(Duration::from_millis(50))) {
            a.handle(ev);
        }
    }
}
