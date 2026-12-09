//! One line of text being typed, with a caret: the picker's query, a
//! settings value, a plugin screen's filter and `s:ask` line, copy mode's
//! search.
//!
//! Every text field in ranma used to be append-only (typing pushed, Backspace
//! popped), so a typo in the middle of a URL meant retyping the end of it
//! (card c487). This is the one editor they all share, so the keys are the
//! same everywhere: the readline keys a shell has taught the fingers.
//!
//! The caret is counted in characters ([`LineEdit::caret`]) but only ever
//! stops between grapheme clusters, so an accented letter written with a
//! combining mark, or an emoji joined with ZWJ, is stepped over and deleted
//! as the one thing it looks like. Drawing is in cells: a wide character takes
//! two, and [`LineEdit::view`] scrolls the text sideways to keep the caret in
//! a field narrower than the line.
//!
//! What a key means is decided in two steps, [`command`] then
//! [`LineEdit::apply`], so each place can let its own keys win first (the
//! picker's Home and End move its list, for one) and hand the rest here.

use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// What a key asks of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Insert(char),
    Left,
    Right,
    /// alt+b, ctrl+←, alt+←: to the start of this word or the one before.
    WordLeft,
    /// alt+f, ctrl+→, alt+→: to the end of this word or the next.
    WordRight,
    /// Home, ctrl+a.
    Start,
    /// End, ctrl+e.
    End,
    Backspace,
    Delete,
    /// ctrl+w: back to the whitespace before, as a shell's ctrl+w.
    RuboutBack,
    /// alt+Backspace, ctrl+Backspace: back to the start of the word.
    KillWordBack,
    /// ctrl+u: everything before the caret.
    KillToStart,
    /// ctrl+k: everything after it.
    KillToEnd,
}

/// What applying a command did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// The text changed.
    Changed,
    /// Only the caret moved.
    Moved,
    /// Nothing: the caret was already there, or nothing to delete.
    Nothing,
}

/// The editing command a key is, if it is one. Typing is a character with no
/// ctrl and no alt (shift is how capitals arrive).
pub fn command(k: &KeyEvent) -> Option<Cmd> {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    Some(match k.code {
        KeyCode::Char(c) if !ctrl && !alt => Cmd::Insert(c),
        KeyCode::Char('a') if ctrl && !alt => Cmd::Start,
        KeyCode::Char('e') if ctrl && !alt => Cmd::End,
        KeyCode::Char('w') if ctrl && !alt => Cmd::RuboutBack,
        KeyCode::Char('u') if ctrl && !alt => Cmd::KillToStart,
        KeyCode::Char('k') if ctrl && !alt => Cmd::KillToEnd,
        KeyCode::Char('b') if alt && !ctrl => Cmd::WordLeft,
        KeyCode::Char('f') if alt && !ctrl => Cmd::WordRight,
        KeyCode::Left if ctrl || alt => Cmd::WordLeft,
        KeyCode::Right if ctrl || alt => Cmd::WordRight,
        KeyCode::Left => Cmd::Left,
        KeyCode::Right => Cmd::Right,
        KeyCode::Home => Cmd::Start,
        KeyCode::End => Cmd::End,
        KeyCode::Backspace if ctrl || alt => Cmd::KillWordBack,
        KeyCode::Backspace => Cmd::Backspace,
        KeyCode::Delete => Cmd::Delete,
        _ => return None,
    })
}

/// A line of text and where the caret is in it.
#[derive(Debug, Clone, Default)]
pub struct LineEdit {
    text: String,
    /// A byte offset, always on a grapheme boundary.
    caret: usize,
    /// The first byte shown when the field was last drawn: the view moves
    /// only as far as it must to keep the caret in it, so it does not jump.
    scroll: Cell<usize>,
}

impl PartialEq for LineEdit {
    /// The text and the caret: where the view was scrolled is drawing's.
    fn eq(&self, other: &LineEdit) -> bool {
        self.text == other.text && self.caret == other.caret
    }
}

impl PartialEq<&str> for LineEdit {
    fn eq(&self, other: &&str) -> bool {
        self.text == *other
    }
}

impl PartialEq<str> for LineEdit {
    fn eq(&self, other: &str) -> bool {
        self.text == other
    }
}

impl std::ops::Deref for LineEdit {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

impl std::fmt::Display for LineEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl From<&str> for LineEdit {
    /// The text, with the caret after it: where typing goes on.
    fn from(s: &str) -> LineEdit {
        LineEdit::from(s.to_string())
    }
}

impl From<String> for LineEdit {
    fn from(text: String) -> LineEdit {
        let caret = text.len();
        LineEdit {
            text,
            caret,
            scroll: Cell::new(0),
        }
    }
}

impl LineEdit {
    pub fn new() -> LineEdit {
        LineEdit::default()
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn into_string(self) -> String {
        self.text
    }

    /// Where the caret is, in characters from the start.
    pub fn caret(&self) -> usize {
        self.text[..self.caret].chars().count()
    }

    /// Where the caret is, as a byte offset into the text.
    pub fn caret_byte(&self) -> usize {
        self.caret
    }

    /// Replace the text; the caret goes after it.
    pub fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.caret = self.text.len();
    }

    pub fn clear(&mut self) {
        self.set(String::new());
    }

    /// Put the caret `n` characters in (past the end is the end), at the
    /// start of the grapheme that character is in.
    pub fn set_caret(&mut self, n: usize) {
        let byte = self
            .text
            .char_indices()
            .nth(n)
            .map_or(self.text.len(), |(b, _)| b);
        self.caret = self.boundary_at_or_before(byte);
    }

    /// Type text at the caret. Control characters (a pasted newline or tab)
    /// are dropped: a line has no room for them.
    pub fn insert_str(&mut self, s: &str) -> Edit {
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return Edit::Nothing;
        }
        self.text.insert_str(self.caret, &clean);
        // A combining mark typed after a letter joins its grapheme; the
        // caret stays after what was typed either way.
        self.caret += clean.len();
        self.caret = self.boundary_at_or_before(self.caret);
        Edit::Changed
    }

    pub fn insert(&mut self, c: char) -> Edit {
        self.insert_str(c.encode_utf8(&mut [0; 4]))
    }

    /// The key, if it edits a line, applied.
    pub fn key(&mut self, k: &KeyEvent) -> Option<Edit> {
        command(k).map(|c| self.apply(c, 0))
    }

    /// Apply `cmd`, never moving the caret or deleting before character
    /// `floor`: the palette's `:` or `?` stays put while what follows it is
    /// edited.
    pub fn apply(&mut self, cmd: Cmd, floor: usize) -> Edit {
        let floor = self.char_to_byte(floor).min(self.text.len());
        let floor = self.boundary_at_or_before(floor);
        let before = (self.text.len(), self.caret);
        let at = self.caret.max(floor);
        let moved_to = |s: &mut LineEdit, to: usize| {
            let to = to.max(floor);
            if to == s.caret {
                Edit::Nothing
            } else {
                s.caret = to;
                Edit::Moved
            }
        };
        match cmd {
            Cmd::Insert(c) => {
                self.caret = at;
                return self.insert(c);
            }
            Cmd::Left => return moved_to(self, self.prev_boundary(at)),
            Cmd::Right => return moved_to(self, self.next_boundary(at)),
            Cmd::WordLeft => return moved_to(self, self.word_start_before(at)),
            Cmd::WordRight => return moved_to(self, self.word_end_after(at)),
            Cmd::Start => return moved_to(self, floor),
            Cmd::End => return moved_to(self, self.text.len()),
            Cmd::Backspace => self.delete(self.prev_boundary(at).max(floor), at),
            Cmd::Delete => self.delete(at, self.next_boundary(at)),
            Cmd::RuboutBack => self.delete(self.space_start_before(at).max(floor), at),
            Cmd::KillWordBack => self.delete(self.word_start_before(at).max(floor), at),
            Cmd::KillToStart => self.delete(floor, at),
            Cmd::KillToEnd => self.delete(at, self.text.len()),
        }
        if self.text.len() != before.0 {
            Edit::Changed
        } else if self.caret != before.1 {
            Edit::Moved
        } else {
            Edit::Nothing
        }
    }

    /// Delete bytes `a..b`; the caret goes to `a`.
    fn delete(&mut self, a: usize, b: usize) {
        if a < b {
            self.text.replace_range(a..b, "");
        }
        self.caret = a.min(self.text.len());
    }

    fn char_to_byte(&self, n: usize) -> usize {
        self.text
            .char_indices()
            .nth(n)
            .map_or(self.text.len(), |(b, _)| b)
    }

    /// Grapheme starts, and the end.
    fn boundaries(&self) -> impl Iterator<Item = usize> + '_ {
        self.text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(self.text.len()))
    }

    fn boundary_at_or_before(&self, byte: usize) -> usize {
        self.boundaries()
            .take_while(|b| *b <= byte)
            .last()
            .unwrap_or(0)
    }

    fn prev_boundary(&self, byte: usize) -> usize {
        self.boundaries()
            .take_while(|b| *b < byte)
            .last()
            .unwrap_or(0)
    }

    fn next_boundary(&self, byte: usize) -> usize {
        self.boundaries()
            .find(|b| *b > byte)
            .unwrap_or(self.text.len())
    }

    /// The graphemes before `byte`, last first, with where each starts.
    fn graphemes_before(&self, byte: usize) -> impl Iterator<Item = (usize, &str)> {
        self.text[..byte].grapheme_indices(true).rev()
    }

    /// readline's backward-word: over what is not a word, then over the word.
    fn word_start_before(&self, byte: usize) -> usize {
        let mut to = byte;
        let mut in_word = false;
        for (i, g) in self.graphemes_before(byte) {
            let w = is_word(g);
            if in_word && !w {
                break;
            }
            in_word |= w;
            to = i;
        }
        to
    }

    /// readline's forward-word: over what is not a word, then to the end of
    /// the word.
    fn word_end_after(&self, byte: usize) -> usize {
        let mut in_word = false;
        for (i, g) in self.text[byte..].grapheme_indices(true) {
            let w = is_word(g);
            if in_word && !w {
                return byte + i;
            }
            in_word |= w;
        }
        self.text.len()
    }

    /// A shell's ctrl+w (unix-word-rubout): back over spaces, then to the
    /// space before, so a URL goes whole.
    fn space_start_before(&self, byte: usize) -> usize {
        let mut to = byte;
        let mut in_word = false;
        for (i, g) in self.graphemes_before(byte) {
            let space = g.chars().all(char::is_whitespace);
            if in_word && space {
                break;
            }
            in_word |= !space;
            to = i;
        }
        to
    }

    /// The part of the line a field `width` cells wide shows, scrolled only as
    /// far as it must be to keep the caret in it since it was last drawn.
    pub fn view(&self, width: usize) -> View {
        let v = fit(&self.text, self.caret, self.scroll.get(), width);
        self.scroll.set(v.scroll);
        v
    }

    /// Where the view was last scrolled to, as a byte offset.
    pub fn scroll(&self) -> usize {
        self.scroll.get()
    }

    /// Keep where a view drawn from a copy of this line scrolled to.
    pub fn remember_scroll(&self, byte: usize) {
        self.scroll.set(byte);
    }
}

/// A letter or a digit: what word motions stop at the edges of.
fn is_word(g: &str) -> bool {
    g.chars().next().is_some_and(char::is_alphanumeric)
}

/// What a field shows of its line: the text before the caret, the grapheme
/// under it (none at the end, where the caret is a blank cell), and the text
/// after it, all within the width asked for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct View {
    pub before: String,
    pub at: Option<String>,
    pub after: String,
    /// Cells from the field's left edge to the caret.
    pub caret_col: usize,
    /// The first byte shown, for the next view to start from.
    pub scroll: usize,
}

impl View {
    /// Everything shown, caret aside.
    pub fn text(&self) -> String {
        format!(
            "{}{}{}",
            self.before,
            self.at.as_deref().unwrap_or(""),
            self.after
        )
    }
}

/// [`LineEdit::view`] without the line: `text` with the caret at byte
/// `caret`, last shown from byte `scroll`, in `width` cells. The caret takes a
/// cell of its own at the end, so the text before it gets `width - 1` there.
pub fn fit(text: &str, caret: usize, scroll: usize, width: usize) -> View {
    if width == 0 {
        return View::default();
    }
    let gs: Vec<(usize, &str, usize)> = text
        .grapheme_indices(true)
        .map(|(i, g)| (i, g, g.width()))
        .collect();
    let n = gs.len();
    let k = gs.iter().position(|(i, ..)| *i >= caret).unwrap_or(n);
    let caret_w = gs.get(k).map_or(1, |g| g.2.max(1));
    let mut s = gs
        .iter()
        .position(|(i, ..)| *i >= scroll)
        .unwrap_or(n)
        .min(k);
    let cells = |a: usize, b: usize| gs[a..b].iter().map(|g| g.2).sum::<usize>();
    // The caret left the view on the right: bring the start along.
    while s < k && cells(s, k) + caret_w > width {
        s += 1;
    }
    // Room on the right with text hidden on the left (the end was deleted,
    // or the field grew): show more of the left.
    while s > 0 && cells(s - 1, n) < width {
        s -= 1;
    }
    let mut e = k;
    let mut used = cells(s, k);
    let at = gs.get(k).filter(|g| used + g.2.max(1) <= width).map(|g| {
        used += g.2.max(1);
        e = k + 1;
        g.1.to_string()
    });
    let at = match (at, gs.get(k)) {
        (None, Some(_)) => Some(" ".to_string()),
        (at, _) => at,
    };
    if e == k + 1 {
        while e < n && used + gs[e].2 <= width {
            used += gs[e].2;
            e += 1;
        }
    }
    let join = |a: usize, b: usize| gs[a..b].iter().map(|g| g.1).collect::<String>();
    View {
        before: join(s, k),
        at,
        after: if e > k { join(k + 1, e) } else { String::new() },
        caret_col: cells(s, k),
        scroll: gs.get(s).map_or(text.len(), |g| g.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(e: &mut LineEdit, code: KeyCode, m: KeyModifiers) -> Option<Edit> {
        e.key(&KeyEvent::new(code, m))
    }

    fn k(e: &mut LineEdit, code: KeyCode) -> Option<Edit> {
        press(e, code, KeyModifiers::NONE)
    }

    fn ctrl(e: &mut LineEdit, c: char) -> Option<Edit> {
        press(e, KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn alt(e: &mut LineEdit, c: char) -> Option<Edit> {
        press(e, KeyCode::Char(c), KeyModifiers::ALT)
    }

    fn typed(e: &mut LineEdit, s: &str) {
        for c in s.chars() {
            k(e, KeyCode::Char(c));
        }
    }

    /// The line with a `|` where the caret is.
    fn shown(e: &LineEdit) -> String {
        let mut s = e.as_str().to_string();
        s.insert(e.caret_byte(), '|');
        s
    }

    #[test]
    fn typing_goes_in_at_the_caret() {
        let mut e = LineEdit::from("https://nightly.kumiko.ink/api/hours");
        assert_eq!(e.caret(), 36, "a line opens with the caret after it");
        for _ in 0..5 {
            k(&mut e, KeyCode::Left);
        }
        typed(&mut e, "v2/");
        assert_eq!(shown(&e), "https://nightly.kumiko.ink/api/v2/|hours");
        k(&mut e, KeyCode::Home);
        typed(&mut e, "x");
        assert_eq!(shown(&e), "x|https://nightly.kumiko.ink/api/v2/hours");
        k(&mut e, KeyCode::End);
        assert_eq!(e.caret(), e.chars().count());
    }

    #[test]
    fn backspace_and_delete_work_at_the_caret() {
        let mut e = LineEdit::from("abcd");
        e.set_caret(2);
        assert_eq!(k(&mut e, KeyCode::Backspace), Some(Edit::Changed));
        assert_eq!(shown(&e), "a|cd");
        assert_eq!(k(&mut e, KeyCode::Delete), Some(Edit::Changed));
        assert_eq!(shown(&e), "a|d");
        k(&mut e, KeyCode::Home);
        assert_eq!(k(&mut e, KeyCode::Backspace), Some(Edit::Nothing));
        k(&mut e, KeyCode::End);
        assert_eq!(k(&mut e, KeyCode::Delete), Some(Edit::Nothing));
        assert_eq!(shown(&e), "ad|");
    }

    #[test]
    fn arrows_stop_at_the_ends() {
        let mut e = LineEdit::from("ab");
        assert_eq!(k(&mut e, KeyCode::Right), Some(Edit::Nothing));
        assert_eq!(k(&mut e, KeyCode::Left), Some(Edit::Moved));
        assert_eq!(k(&mut e, KeyCode::Left), Some(Edit::Moved));
        assert_eq!(k(&mut e, KeyCode::Left), Some(Edit::Nothing));
        assert_eq!(e.caret(), 0);
    }

    #[test]
    fn emacs_keys_reach_the_ends_and_kill() {
        let mut e = LineEdit::from("one two three");
        assert_eq!(ctrl(&mut e, 'a'), Some(Edit::Moved));
        assert_eq!(e.caret(), 0);
        assert_eq!(ctrl(&mut e, 'e'), Some(Edit::Moved));
        assert_eq!(e.caret(), 13);
        e.set_caret(4);
        assert_eq!(ctrl(&mut e, 'k'), Some(Edit::Changed));
        assert_eq!(shown(&e), "one |");
        let mut e = LineEdit::from("one two three");
        e.set_caret(8);
        assert_eq!(ctrl(&mut e, 'u'), Some(Edit::Changed));
        assert_eq!(shown(&e), "|three");
        assert_eq!(ctrl(&mut e, 'u'), Some(Edit::Nothing));
    }

    #[test]
    fn words_are_letters_and_digits() {
        let mut e = LineEdit::from("https://nightly.kumiko.ink/api/hours");
        alt(&mut e, 'b');
        assert_eq!(shown(&e), "https://nightly.kumiko.ink/api/|hours");
        alt(&mut e, 'b');
        assert_eq!(shown(&e), "https://nightly.kumiko.ink/|api/hours");
        press(&mut e, KeyCode::Left, KeyModifiers::CONTROL);
        assert_eq!(shown(&e), "https://nightly.kumiko.|ink/api/hours");
        press(&mut e, KeyCode::Left, KeyModifiers::ALT);
        assert_eq!(shown(&e), "https://nightly.|kumiko.ink/api/hours");
        alt(&mut e, 'f');
        assert_eq!(shown(&e), "https://nightly.kumiko|.ink/api/hours");
        press(&mut e, KeyCode::Right, KeyModifiers::CONTROL);
        assert_eq!(shown(&e), "https://nightly.kumiko.ink|/api/hours");
        press(&mut e, KeyCode::Right, KeyModifiers::ALT);
        assert_eq!(shown(&e), "https://nightly.kumiko.ink/api|/hours");
        // Off the ends, a word motion stops there.
        let mut e = LineEdit::from("  a  ");
        alt(&mut e, 'f');
        assert_eq!(e.caret(), 5);
        alt(&mut e, 'b');
        assert_eq!(shown(&e), "  |a  ");
        alt(&mut e, 'b');
        assert_eq!(shown(&e), "|  a  ");
        assert_eq!(alt(&mut e, 'b'), Some(Edit::Nothing));
    }

    #[test]
    fn ctrl_w_takes_back_to_the_space_and_alt_backspace_a_word() {
        let mut e = LineEdit::from("open https://kumiko.ink/api  ");
        assert_eq!(ctrl(&mut e, 'w'), Some(Edit::Changed));
        assert_eq!(
            shown(&e),
            "open |",
            "a URL goes whole, the spaces after it too"
        );
        ctrl(&mut e, 'w');
        assert_eq!(shown(&e), "|");
        let mut e = LineEdit::from("open https://kumiko.ink/api");
        press(&mut e, KeyCode::Backspace, KeyModifiers::ALT);
        assert_eq!(shown(&e), "open https://kumiko.ink/|");
        press(&mut e, KeyCode::Backspace, KeyModifiers::CONTROL);
        assert_eq!(shown(&e), "open https://kumiko.|");
        // Mid-line, only what is before the caret goes.
        let mut e = LineEdit::from("alpha beta gamma");
        e.set_caret(10);
        ctrl(&mut e, 'w');
        assert_eq!(shown(&e), "alpha | gamma");
    }

    #[test]
    fn a_wide_character_is_one_step_and_two_cells() {
        let mut e = LineEdit::from("日本語");
        assert_eq!(e.caret(), 3);
        k(&mut e, KeyCode::Left);
        assert_eq!(e.caret(), 2);
        k(&mut e, KeyCode::Backspace);
        assert_eq!(shown(&e), "日|語");
        let v = e.view(20);
        assert_eq!(v.caret_col, 2, "the caret is drawn after two cells");
        assert_eq!(v.at.as_deref(), Some("語"));
    }

    #[test]
    fn a_combining_mark_and_an_emoji_sequence_move_as_one() {
        // "e" + COMBINING ACUTE: two characters, one letter.
        let mut e = LineEdit::from("cafe\u{301}!");
        k(&mut e, KeyCode::Left);
        k(&mut e, KeyCode::Left);
        assert_eq!(e.caret(), 3, "before the e, not between it and its accent");
        k(&mut e, KeyCode::Delete);
        assert_eq!(e.as_str(), "caf!");
        // A family: three people joined by ZWJs is one grapheme of five chars.
        let fam = "\u{1F469}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let mut e = LineEdit::from(format!("a{fam}b"));
        k(&mut e, KeyCode::Left);
        k(&mut e, KeyCode::Left);
        assert_eq!(e.caret(), 1);
        k(&mut e, KeyCode::Right);
        assert_eq!(e.caret(), 6, "over all five at once");
        k(&mut e, KeyCode::Backspace);
        assert_eq!(e.as_str(), "ab");
        // A caret set inside a grapheme goes to its start.
        let mut e = LineEdit::from("e\u{301}x");
        e.set_caret(1);
        assert_eq!(e.caret(), 0);
        // A combining mark typed after a letter joins it.
        let mut e = LineEdit::from("e");
        typed(&mut e, "\u{301}");
        assert_eq!(e.caret(), 2);
        k(&mut e, KeyCode::Backspace);
        assert_eq!(e.as_str(), "");
    }

    #[test]
    fn a_paste_goes_in_at_the_caret_without_control_characters() {
        let mut e = LineEdit::from("ab");
        e.set_caret(1);
        assert_eq!(e.insert_str("x\ty\n"), Edit::Changed);
        assert_eq!(shown(&e), "axy|b");
        assert_eq!(e.insert_str("\n"), Edit::Nothing);
    }

    #[test]
    fn other_keys_are_not_editing() {
        let mut e = LineEdit::from("ab");
        for (code, m) in [
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Esc, KeyModifiers::NONE),
            (KeyCode::Up, KeyModifiers::NONE),
            (KeyCode::Tab, KeyModifiers::NONE),
            (KeyCode::Char('x'), KeyModifiers::CONTROL),
            (KeyCode::Char('x'), KeyModifiers::ALT),
            (
                KeyCode::Char('a'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ),
        ] {
            assert_eq!(press(&mut e, code, m), None, "{code:?} {m:?}");
        }
        // Shift is how capitals come.
        assert_eq!(
            press(&mut e, KeyCode::Char('C'), KeyModifiers::SHIFT),
            Some(Edit::Changed)
        );
        assert_eq!(e.as_str(), "abC");
    }

    #[test]
    fn a_floor_keeps_a_prefix() {
        let mut e = LineEdit::from(":det");
        assert_eq!(e.apply(Cmd::Start, 1), Edit::Moved);
        assert_eq!(e.caret(), 1);
        assert_eq!(e.apply(Cmd::Left, 1), Edit::Nothing);
        assert_eq!(e.apply(Cmd::Backspace, 1), Edit::Nothing);
        assert_eq!(e.apply(Cmd::WordLeft, 1), Edit::Nothing);
        e.apply(Cmd::End, 1);
        assert_eq!(e.apply(Cmd::KillWordBack, 1), Edit::Changed);
        assert_eq!(shown(&e), ":|");
        e.set(":a b");
        e.apply(Cmd::RuboutBack, 1);
        e.apply(Cmd::RuboutBack, 1);
        assert_eq!(shown(&e), ":|");
        e.set(":abc");
        e.apply(Cmd::KillToStart, 1);
        assert_eq!(shown(&e), ":|");
        // A caret left under the floor types after it.
        e.set_caret(0);
        e.apply(Cmd::Insert('x'), 1);
        assert_eq!(shown(&e), ":x|");
        // A floor past the end is the end.
        assert_eq!(e.apply(Cmd::Start, 9), Edit::Nothing);
    }

    #[test]
    fn set_clear_and_conversions() {
        let mut e = LineEdit::new();
        assert!(e.is_empty());
        e.set("abc");
        assert_eq!(e.caret(), 3);
        assert_eq!(e, "abc");
        assert_eq!(&e, "abc");
        assert_eq!(e.to_string(), "abc");
        assert_eq!(format!("[{e}]"), "[abc]");
        e.clear();
        assert_eq!(e.caret(), 0);
        assert_eq!(LineEdit::from("x").into_string(), "x");
        // Two lines are equal by text and caret, not by how they were drawn.
        let a = LineEdit::from("abcdef");
        let b = a.clone();
        a.view(3);
        assert_eq!(a, b);
        let mut c = b.clone();
        c.set_caret(0);
        assert_ne!(b, c);
    }

    #[test]
    fn the_view_follows_the_caret_and_stays_put_otherwise() {
        let mut e = LineEdit::from("0123456789");
        // The end caret needs a cell: nine characters and the caret.
        let v = e.view(10);
        assert_eq!(
            (v.before.as_str(), v.caret_col, v.at.as_deref()),
            ("123456789", 9, None)
        );
        // Moving left keeps the view until the caret leaves it.
        for _ in 0..5 {
            k(&mut e, KeyCode::Left);
        }
        let v = e.view(10);
        assert_eq!(v.text(), "123456789");
        assert_eq!((v.caret_col, v.at.as_deref()), (4, Some("5")));
        for _ in 0..5 {
            k(&mut e, KeyCode::Left);
        }
        let v = e.view(10);
        assert_eq!((v.text().as_str(), v.caret_col), ("0123456789", 0));
        // Right to the edge, and one more scrolls by one.
        e.set_caret(9);
        let v = e.view(10);
        assert_eq!((v.text().as_str(), v.caret_col), ("0123456789", 9));
        k(&mut e, KeyCode::Right);
        let v = e.view(10);
        assert_eq!((v.before.as_str(), v.caret_col), ("123456789", 9));
        assert_eq!(e.scroll(), 1);
        // Deleting at the end brings the hidden start back.
        k(&mut e, KeyCode::Backspace);
        let v = e.view(10);
        assert_eq!((v.before.as_str(), v.caret_col), ("012345678", 9));
    }

    #[test]
    fn the_view_counts_cells() {
        let e = LineEdit::from("日本語のテキスト");
        let v = e.view(7);
        assert_eq!(v.before, "キスト", "three wide characters and the caret");
        assert_eq!(v.caret_col, 6);
        let mut e = LineEdit::from("ab日");
        e.set_caret(2);
        let v = e.view(3);
        assert_eq!((v.before.as_str(), v.at.as_deref()), ("b", Some("日")));
        // Too narrow for the wide character under the caret: a blank caret.
        let v = fit("日", 0, 0, 1);
        assert_eq!((v.at.as_deref(), v.caret_col), (Some(" "), 0));
        assert_eq!(fit("abc", 0, 0, 0), View::default());
        // The text after the caret is cut where the field ends.
        let v = fit("abcdef", 1, 0, 4);
        assert_eq!(
            (v.before.as_str(), v.at.as_deref(), v.after.as_str()),
            ("a", Some("b"), "cd")
        );
        // A wide character that does not fit after the caret is left out.
        let v = fit("ab日", 0, 0, 3);
        assert_eq!(v.text(), "ab");
    }

    #[test]
    fn a_scroll_past_the_caret_comes_back_to_it() {
        let v = fit("0123456789", 2, 8, 5);
        assert_eq!((v.before.as_str(), v.caret_col, v.scroll), ("", 0, 2));
        let e = LineEdit::from("abc");
        e.remember_scroll(99);
        assert_eq!(e.view(10).text(), "abc");
    }
}
