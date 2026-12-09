//! Copy mode and search: vi keys over a pane's scrollback, selections, `/`.
//!
//! alacritty_terminal has a vi mode of its own: a cursor independent of the
//! program's, motions (words, brackets, screen positions), selections that follow
//! that cursor, and a regex search over the whole grid. Copy mode is a keymap over
//! it plus the clipboard: a yank goes to the host terminal as OSC 52, which kitty,
//! foot, wezterm, alacritty and tmux all accept.

use crate::action::Action;
use crate::config::BindAction;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::search::Match;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vi_mode::ViMotion;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{App, Mode};
use crate::layout::PaneId;
use crate::lineedit::{Edit, LineEdit};
use crate::linesearch::{self, Pattern};
use crate::pane::Proxy;

pub struct CopyState {
    pub pane: PaneId,
    pub search: Option<Search>,
    /// Copy mode was entered by `search`: cancelling the search leaves it entirely.
    entered_by_search: bool,
    /// Matches in the visible rows, for highlighting; the current one separately.
    pub hits: Vec<Match>,
    pub current: Option<Match>,
}

pub struct Search {
    /// What is typed after `/` or `?`, with its caret.
    pub query: LineEdit,
    regex: Option<Pattern>,
    /// The prompt is open and keys edit the query.
    pub editing: bool,
    /// Searching up, towards older output.
    pub backward: bool,
    /// Where the search started; each edit of the query searches from here again.
    origin: Point,
    /// The query compiled but matched nothing, or did not compile.
    pub failed: bool,
}

impl App {
    pub fn copy_state(&self) -> Option<&CopyState> {
        self.copy.as_ref()
    }

    /// Enter copy mode on the focused pane; with `search`, open the search prompt
    /// (`true` searches backward, towards older output).
    pub(super) fn enter_copy_mode(&mut self, search: Option<bool>) {
        let Some(id) = self.focused() else {
            return;
        };
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        let origin = {
            let mut term = pane.term.lock();
            if !term.mode().contains(TermMode::VI) {
                term.toggle_vi_mode();
            }
            term.vi_mode_cursor.point
        };
        let already = self.copy.as_ref().is_some_and(|c| c.pane == id);
        if !already {
            self.copy = Some(CopyState {
                pane: id,
                search: None,
                entered_by_search: search.is_some(),
                hits: Vec::new(),
                current: None,
            });
        }
        if let (Some(backward), Some(c)) = (search, self.copy.as_mut()) {
            c.search = Some(Search {
                query: LineEdit::new(),
                regex: None,
                editing: true,
                backward,
                origin,
                failed: false,
            });
            c.current = None;
            c.hits.clear();
        }
        // Through set_mode, which leaves a user mode: entered from one (a vi
        // layer's `v`), copy mode used to keep it, and it outlived copy mode.
        self.set_mode(Mode::Copy);
    }

    /// Leave copy mode: drop the vi cursor and selection, back to the live screen.
    pub(super) fn exit_copy_mode(&mut self) {
        let Some(c) = self.copy.take() else {
            return;
        };
        if let Some(pane) = self.panes.get(&c.pane) {
            let mut term = pane.term.lock();
            if term.mode().contains(TermMode::VI) {
                term.toggle_vi_mode();
            }
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
        }
        if self.mode == Mode::Copy {
            self.mode = Mode::Normal;
        }
        self.dirty = true;
    }

    pub(super) fn copy_key(&mut self, key: &KeyEvent) {
        let Some(c) = self.copy.as_ref() else {
            self.mode = Mode::Normal;
            return;
        };
        let (id, editing) = (c.pane, c.search.as_ref().is_some_and(|s| s.editing));
        if !self.panes.contains_key(&id) {
            self.exit_copy_mode();
            return;
        }
        self.dirty = true;
        if editing {
            self.search_prompt_key(id, key);
        } else {
            self.vi_key(id, key);
        }
        self.refresh_hits();
    }

    fn search_prompt_key(&mut self, id: PaneId, key: &KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let c = self.copy.as_mut().expect("checked");
        let s = c.search.as_mut().expect("editing");
        match key.code {
            KeyCode::Esc => {
                if c.entered_by_search {
                    self.exit_copy_mode();
                } else {
                    // Back to where the search started, still in copy mode.
                    let origin = s.origin;
                    c.search = None;
                    c.current = None;
                    if let Some(p) = self.panes.get(&id) {
                        p.term.lock().vi_goto_point(origin);
                    }
                }
                return;
            }
            KeyCode::Char('c' | 'g') if ctrl => {
                self.exit_copy_mode();
                return;
            }
            KeyCode::Enter => {
                s.editing = false;
                // An empty or failed search has nothing to stay on.
                if s.failed || s.query.is_empty() {
                    if c.entered_by_search {
                        self.exit_copy_mode();
                    } else {
                        c.search = None;
                    }
                }
                return;
            }
            _ => match s.query.key(key) {
                // Only a changed query searches again: moving the caret
                // leaves the match where it is.
                Some(Edit::Changed) => {}
                _ => return,
            },
        }
        self.search_from_origin(id);
    }

    /// A paste while the search prompt is open: its first line goes in at
    /// the caret. Outside the prompt copy mode takes no text.
    pub(super) fn copy_paste(&mut self, text: &str) {
        let Some(c) = self.copy.as_mut() else {
            return;
        };
        let id = c.pane;
        let Some(s) = c.search.as_mut().filter(|s| s.editing) else {
            return;
        };
        if s.query.insert_str(text.lines().next().unwrap_or("")) == Edit::Changed {
            self.dirty = true;
            self.search_from_origin(id);
            self.refresh_hits();
        }
    }

    /// Re-run the search from where it started: typing narrows the match in place
    /// instead of walking away from it.
    fn search_from_origin(&mut self, id: PaneId) {
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        let c = self.copy.as_mut().expect("in copy mode");
        let s = c.search.as_mut().expect("searching");
        s.regex = if s.query.is_empty() {
            None
        } else {
            Pattern::new(&s.query).ok()
        };
        let mut term = pane.term.lock();
        let Some(regex) = s.regex.as_ref() else {
            s.failed = !s.query.is_empty();
            c.current = None;
            term.vi_goto_point(s.origin);
            return;
        };
        c.current = linesearch::next_match(&term, regex, s.origin, s.backward);
        s.failed = c.current.is_none();
        match &c.current {
            Some(m) => term.vi_goto_point(*m.start()),
            None => term.vi_goto_point(s.origin),
        }
    }

    /// `n` / `N`: the next match in the search's direction, or the other way.
    fn search_again(&mut self, id: PaneId, reverse: bool) {
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        let c = self.copy.as_mut().expect("in copy mode");
        let Some(s) = c.search.as_mut() else {
            return;
        };
        let Some(regex) = s.regex.as_ref() else {
            return;
        };
        let backward = s.backward != reverse;
        let mut term = pane.term.lock();
        let from = term.vi_mode_cursor.point;
        // Step off the current match first, or the search finds it again.
        let origin = if backward {
            from.sub(&*term, Boundary::None, 1)
        } else {
            from.add(&*term, Boundary::None, 1)
        };
        if let Some(m) = linesearch::next_match(&term, regex, origin, backward) {
            term.vi_goto_point(*m.start());
            c.current = Some(m);
            s.failed = false;
        } else {
            s.failed = true;
        }
    }

    /// A key in copy mode: what `ranma.bind(key, action, { mode = "copy" })`
    /// gave it (card c426), the defaults being `assets/init.lua`'s; an
    /// unbound key does nothing.
    fn vi_key(&mut self, _id: PaneId, key: &KeyEvent) {
        let Some(chord) = crate::input::chord_of(key) else {
            return;
        };
        let Some(bind) = self.config.copy_binds.get(&chord).map(|b| b.action.clone()) else {
            return;
        };
        match bind {
            BindAction::Builtin(a) => self.run_action(a),
            BindAction::Lua(f) => match self.config.lua.registry_value::<mlua::Function>(&f) {
                Ok(f) => {
                    self.call_lua(|_| f.call::<()>(()));
                }
                Err(_) => self.status = Some("lua: bind function is gone".into()),
            },
            BindAction::Folder(_) => {}
        }
    }

    /// One of copy mode's commands; outside copy mode it enters it first.
    pub(super) fn copy_action(&mut self, a: Action) {
        use crate::action::{CopyMotion as M, CopyPage, CopySelect};
        if self.copy.is_none() {
            self.enter_copy_mode(None);
        }
        let Some(id) = self.copy.as_ref().map(|c| c.pane) else {
            return;
        };
        let Some(pane) = self.panes.get(&id) else {
            self.exit_copy_mode();
            return;
        };
        self.dirty = true;
        match a {
            Action::CopyMove(m) => {
                let mut term = pane.term.lock();
                let motion = match m {
                    M::Left => Some(ViMotion::Left),
                    M::Down => Some(ViMotion::Down),
                    M::Up => Some(ViMotion::Up),
                    M::Right => Some(ViMotion::Right),
                    M::WordNext => Some(ViMotion::SemanticRight),
                    M::WordPrev => Some(ViMotion::SemanticLeft),
                    M::WordEnd => Some(ViMotion::SemanticRightEnd),
                    M::BigWordNext => Some(ViMotion::WordRight),
                    M::BigWordPrev => Some(ViMotion::WordLeft),
                    M::BigWordEnd => Some(ViMotion::WordRightEnd),
                    M::LineStart => Some(ViMotion::First),
                    M::LineEnd => Some(ViMotion::Last),
                    M::FirstChar => Some(ViMotion::FirstOccupied),
                    M::ScreenTop => Some(ViMotion::High),
                    M::ScreenMiddle => Some(ViMotion::Middle),
                    M::ScreenBottom => Some(ViMotion::Low),
                    M::Bracket => Some(ViMotion::Bracket),
                    M::Top | M::Bottom => None,
                };
                match (motion, m) {
                    (Some(v), _) => {
                        term.vi_motion(v);
                        let p = term.vi_mode_cursor.point;
                        term.scroll_to_point(p);
                    }
                    (None, M::Top) => {
                        let top = Point::new(term.topmost_line(), Column(0));
                        term.vi_goto_point(top);
                    }
                    (None, _) => {
                        let bottom = Point::new(term.bottommost_line(), Column(0));
                        term.vi_goto_point(bottom);
                    }
                }
            }
            Action::CopyPage(p) => {
                let (half, up) = match p {
                    CopyPage::Up => (false, true),
                    CopyPage::Down => (false, false),
                    CopyPage::HalfUp => (true, true),
                    CopyPage::HalfDown => (true, false),
                };
                page(&mut pane.term.lock(), half, up);
            }
            Action::CopySelect(k) => {
                let ty = match k {
                    CopySelect::Char => SelectionType::Simple,
                    CopySelect::Line => SelectionType::Lines,
                    CopySelect::Block => SelectionType::Block,
                };
                toggle_selection(&mut pane.term.lock(), ty);
            }
            Action::CopyYank => self.yank(id),
            Action::CopySearch { backward } => self.enter_copy_mode(Some(backward)),
            Action::CopyNext => self.search_again(id, false),
            Action::CopyPrev => self.search_again(id, true),
            Action::CopyExit => self.exit_copy_mode(),
            _ => {}
        }
        self.refresh_hits();
    }

    /// Copy the selection (or the current search match, when nothing is
    /// selected) to the host clipboard, and leave copy mode.
    fn yank(&mut self, id: PaneId) {
        let text = {
            let pane = self.panes.get(&id).expect("checked");
            let mut term = pane.term.lock();
            if term.selection.is_none()
                && let Some(m) = self.copy.as_ref().and_then(|c| c.current.clone())
            {
                let mut sel = Selection::new(SelectionType::Simple, *m.start(), Side::Left);
                sel.update(*m.end(), Side::Right);
                term.selection = Some(sel);
            }
            term.selection_to_string()
        };
        match text.filter(|t| !t.is_empty()) {
            Some(t) => {
                let n = t.chars().count();
                self.set_host_clipboard(&t, "copy_mode", Some(id));
                self.status = Some(format!(
                    "copied {n} character{}",
                    if n == 1 { "" } else { "s" }
                ));
            }
            None => self.status = Some("nothing selected (v starts a selection)".into()),
        }
        self.exit_copy_mode();
    }

    /// Recompute the matches in the visible rows, for highlighting.
    pub(super) fn refresh_hits(&mut self) {
        let Some(c) = self.copy.as_mut() else {
            return;
        };
        c.hits.clear();
        let Some(pane) = self.panes.get(&c.pane) else {
            return;
        };
        let Some(regex) = c.search.as_ref().and_then(|s| s.regex.as_ref()) else {
            return;
        };
        let term = pane.term.lock();
        let offset = term.grid().display_offset() as i32;
        let first = -offset;
        let last = first + term.screen_lines() as i32 - 1;
        // A screenful of matches is plenty.
        c.hits = linesearch::matches_down(&term, regex, first, last, 500);
    }

    /// The wheel in copy mode moves the view and keeps the vi cursor in it.
    pub(super) fn copy_scroll(&mut self, lines: i32) {
        let Some(c) = self.copy.as_ref() else {
            return;
        };
        if let Some(p) = self.panes.get(&c.pane) {
            let mut term = p.term.lock();
            term.scroll_display(Scroll::Delta(lines));
            let motion = if lines > 0 {
                ViMotion::High
            } else {
                ViMotion::Low
            };
            let offset = term.grid().display_offset() as i32;
            let cur = term.vi_mode_cursor.point.line.0;
            let (top, bottom) = (-offset, -offset + term.screen_lines() as i32 - 1);
            if cur < top || cur > bottom {
                term.vi_motion(motion);
            }
        }
        self.refresh_hits();
        self.dirty = true;
    }

    /// Queue an OSC 52 write setting the host's clipboard (under WSL, set
    /// Windows' clipboard directly too), and tell the `copy` hook: `source` is what copied (`copy_mode`, `mouse`, `hints`,
    /// `osc52`, `lua`), `pane` the pane it came from.
    pub(super) fn set_host_clipboard(&mut self, text: &str, source: &str, pane: Option<PaneId>) {
        self.remember_copy(text);
        let mut seq = b"\x1b]52;c;".to_vec();
        seq.extend_from_slice(base64(text.as_bytes()).as_bytes());
        seq.push(0x07);
        self.host_out.push(seq);
        // OSC 52 can be lost on its way to Windows' clipboard (ConPTY, or the
        // clipboard held open by another program), so under WSL it is set
        // directly as well.
        if crate::winclip::wanted(
            self.config.settings.windows_clipboard,
            crate::winclip::wsl(),
            self.client_remote,
            text,
        ) {
            if self.win_clip.is_none() {
                self.win_clip = crate::winclip::Writer::spawn(self.tx.clone());
            }
            if let Some(w) = &self.win_clip {
                w.send(text);
            }
        }
        // Terminals that ignore OSC 52 (VTE's, an xterm not allowed to) said
        // nothing and dropped the copy; a local one's clipboard is this
        // machine's, so it is set here too.
        if crate::sysclip::wanted(
            self.config.settings.system_clipboard,
            crate::winclip::wsl(),
            self.client_remote,
            text,
        ) {
            let tx = self.tx.clone();
            let writer = self.sys_clip.get_or_insert_with(|| {
                crate::sysclip::local_tool().and_then(|t| crate::sysclip::spawn(t, tx))
            });
            if let Some(w) = writer {
                w.send(text);
            }
        }
        // A hook that copies (a history plugin putting one back) does not
        // hear its own copy: it would hear it forever.
        if !self.in_copy_hook {
            self.in_copy_hook = true;
            let text = text.to_string();
            let source = source.to_string();
            self.emit(crate::config::Event::Copy, |t| {
                t.set("text", text)?;
                t.set("source", source)?;
                t.set("pane", pane)
            });
            self.in_copy_hook = false;
        }
    }
}

/// v / V / Ctrl+v: start a selection of that type at the vi cursor, or drop it if
/// one of that type is already there (as in vim).
fn toggle_selection(term: &mut Term<Proxy>, ty: SelectionType) {
    if term.selection.as_ref().is_some_and(|s| s.ty == ty) {
        term.selection = None;
        return;
    }
    let p = term.vi_mode_cursor.point;
    term.selection = Some(Selection::new(ty, p, Side::Left));
    // Include the cell under the cursor, as vim does.
    if let Some(sel) = term.selection.as_mut() {
        sel.update(p, Side::Right);
    }
}

/// Half a page with Ctrl+u / Ctrl+d, a whole one with Ctrl+b / Ctrl+f and the
/// page keys: the view and the cursor move together.
fn page(term: &mut Term<Proxy>, half: bool, up: bool) {
    let rows = term.screen_lines() as i32;
    let n = if half {
        rows / 2
    } else {
        rows.saturating_sub(1)
    }
    .max(1);
    term.scroll_display(Scroll::Delta(if up { n } else { -n }));
    let mut p = term.vi_mode_cursor.point;
    p.line = Line(
        (p.line.0 + if up { -n } else { n }).clamp(term.topmost_line().0, term.bottommost_line().0),
    );
    term.vi_goto_point(p);
}

/// Standard base64 with padding, for OSC 52.
pub fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64("日本".as_bytes()), "5pel5pys");
    }

    use super::*;
    use crate::app::testing;

    fn press(a: &mut App, code: KeyCode, mods: KeyModifiers) {
        a.copy_key(&KeyEvent::new(code, mods));
    }

    fn typed(a: &mut App, text: &str) {
        for c in text.chars() {
            press(a, KeyCode::Char(c), KeyModifiers::NONE);
        }
    }

    fn copied(a: &App) -> Vec<String> {
        a.host_out
            .iter()
            .filter_map(|s| s.strip_prefix(b"\x1b]52;c;".as_slice()))
            .map(|s| {
                String::from_utf8_lossy(s)
                    .trim_end_matches('\x07')
                    .to_string()
            })
            .collect()
    }

    /// Three lines on a real pane, with the cursor after the last.
    fn three_lines() -> (
        App,
        PaneId,
        std::sync::mpsc::Receiver<crate::pane::AppEvent>,
    ) {
        let (mut a, events) = testing::app(None);
        let id = testing::open_showing(
            &mut a,
            r"printf 'alpha beta\ngamma alpha\ndelta'; exec cat",
            "delta",
        );
        (a, id, events)
    }

    fn at(m: &Match) -> (i32, usize) {
        (m.start().line.0, m.start().column.0)
    }

    #[test]
    fn a_search_typed_in_copy_mode_walks_its_matches_and_yanks_one() {
        let (mut a, id, _events) = three_lines();
        a.enter_copy_mode(None);
        assert_eq!(a.copy_state().map(|c| c.pane), Some(id));
        assert_eq!(a.mode, Mode::Copy);
        // `?` searches up from the cursor; each letter narrows in place.
        typed(&mut a, "?alpha");
        let c = a.copy_state().unwrap();
        let s = c.search.as_ref().unwrap();
        assert!(s.editing && s.backward && !s.failed);
        assert_eq!(s.query, "alpha");
        assert_eq!(
            c.current.as_ref().map(at),
            Some((1, 6)),
            "the nearest, above"
        );
        assert_eq!(c.hits.len(), 2, "both lit");
        press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        assert!(!a.copy_state().unwrap().search.as_ref().unwrap().editing);
        // n goes on the way the search went, N back.
        typed(&mut a, "n");
        assert_eq!(
            a.copy_state().unwrap().current.as_ref().map(at),
            Some((0, 0))
        );
        typed(&mut a, "N");
        assert_eq!(
            a.copy_state().unwrap().current.as_ref().map(at),
            Some((1, 6))
        );
        // y with nothing selected copies the match, and leaves copy mode.
        typed(&mut a, "y");
        assert_eq!(copied(&a), [base64(b"alpha")]);
        assert_eq!(a.status.as_deref(), Some("copied 5 characters"));
        assert!(a.copy_state().is_none());
        assert_eq!(a.mode, Mode::Normal);
    }

    #[test]
    fn a_search_that_fails_or_is_cancelled_goes_back_where_it_started() {
        let (mut a, _id, _events) = three_lines();
        // Entered by a search: an empty one leaves copy mode altogether.
        a.enter_copy_mode(Some(false));
        typed(&mut a, "zzz");
        assert!(a.copy_state().unwrap().search.as_ref().unwrap().failed);
        assert!(a.copy_state().unwrap().current.is_none());
        for _ in 0..3 {
            press(&mut a, KeyCode::Backspace, KeyModifiers::NONE);
        }
        assert!(!a.copy_state().unwrap().search.as_ref().unwrap().failed);
        press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        assert!(a.copy_state().is_none());

        // In copy mode already: Escape ends the search and stays, at the
        // point it started from.
        a.enter_copy_mode(None);
        let cursor = |a: &App| {
            a.panes[&a.copy_state().unwrap().pane]
                .term
                .lock()
                .vi_mode_cursor
                .point
        };
        let origin = cursor(&a);
        typed(&mut a, "/gamma");
        typed(&mut a, "?");
        // `?` is a letter of the query while it is typed.
        assert_eq!(
            a.copy_state().unwrap().search.as_ref().unwrap().query,
            "gamma?"
        );
        press(&mut a, KeyCode::Char('u'), KeyModifiers::CONTROL);
        typed(&mut a, "gam");
        assert_ne!(cursor(&a), origin);
        press(&mut a, KeyCode::Esc, KeyModifiers::NONE);
        assert!(a.copy_state().unwrap().search.is_none());
        assert_eq!(cursor(&a), origin);
        // A failed search, confirmed, is dropped; ctrl+c in the prompt leaves.
        typed(&mut a, "/qqq");
        press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        assert!(a.copy_state().unwrap().search.is_none());
        typed(&mut a, "/");
        press(&mut a, KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(a.copy_state().is_none());
    }

    #[test]
    fn the_search_query_has_a_caret_and_takes_a_paste_there() {
        let (mut a, _id, _events) = three_lines();
        a.enter_copy_mode(None);
        typed(&mut a, "?alpa");
        assert!(a.copy_state().unwrap().search.as_ref().unwrap().failed);
        // Back one, the missing letter in the middle: the search runs again.
        press(&mut a, KeyCode::Left, KeyModifiers::NONE);
        typed(&mut a, "h");
        let c = a.copy_state().unwrap();
        let s = c.search.as_ref().unwrap();
        assert_eq!((s.query.as_str(), s.query.caret()), ("alpha", 4));
        assert!(!s.failed);
        assert_eq!(c.current.as_ref().map(at), Some((1, 6)));
        // Moving the caret alone does not search again.
        press(&mut a, KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(
            a.copy_state()
                .unwrap()
                .search
                .as_ref()
                .unwrap()
                .query
                .caret(),
            0
        );
        assert_eq!(
            a.copy_state().unwrap().current.as_ref().map(at),
            Some((1, 6))
        );
        // ctrl+k takes it all from the start; a paste goes in at the caret,
        // its first line only.
        press(&mut a, KeyCode::Char('k'), KeyModifiers::CONTROL);
        a.copy_paste("gamma\nnot this");
        let c = a.copy_state().unwrap();
        assert_eq!(c.search.as_ref().unwrap().query, "gamma");
        assert_eq!(c.current.as_ref().map(at), Some((1, 0)));
        // Once the prompt is closed, a paste is not text for anything.
        press(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        a.copy_paste("delta");
        assert_eq!(
            a.copy_state().unwrap().search.as_ref().unwrap().query,
            "gamma"
        );
    }

    #[test]
    fn lines_selected_with_motions_are_yanked_whole() {
        let (mut a, _id, _events) = three_lines();
        a.enter_copy_mode(None);
        // To the top, select by line, one down, yank.
        typed(&mut a, "gVj");
        typed(&mut a, "y");
        let got = copied(&a);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0], base64(b"alpha beta\ngamma alpha\n"));
        // From the start of the second line, a word forward and a character
        // selection to its end: `alpha`.
        a.enter_copy_mode(None);
        typed(&mut a, "gj0wvel");
        typed(&mut a, "hy");
        assert_eq!(copied(&a)[1], base64(b"alpha"));
        // Nothing selected and no match: nothing to copy, and it says how.
        a.enter_copy_mode(None);
        typed(&mut a, "y");
        assert_eq!(copied(&a).len(), 2);
        assert_eq!(
            a.status.as_deref(),
            Some("nothing selected (v starts a selection)")
        );
        // q leaves without copying; a key nothing binds does nothing.
        a.enter_copy_mode(None);
        typed(&mut a, "zq");
        assert!(a.copy_state().is_none());
    }
}
