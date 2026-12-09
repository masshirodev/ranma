//! Toasts: short notifications stacked in a corner, gone after a few seconds.
//!
//! They come from Lua (`ranma.toast`), from `ranma notify` run in any pane (see
//! `ipc`), and from ranma itself (a bell in a pane nobody can see). They never
//! take focus or keys; a click dismisses one, and runs what its sender gave
//! for a click (a Lua toast's `on_click`, a failed update's log).

use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthChar;

use crate::layout::Rect;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// More than this and the oldest go first: a flood of toasts should not bury
/// the screen.
pub const MAX_SHOWN: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Normal,
    Urgent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub id: u64,
    /// Who sent it (a notifying pane's title), shown before the text and the
    /// first thing shortened when the two do not fit: a long `user@host:path`
    /// must never push the message itself out of the box.
    pub source: Option<String>,
    pub text: String,
    /// A mark before the text in a style of its own (`ranma.toast`'s `icon`
    /// and `icon_style`): a green tick on a build that passed.
    pub icon: Option<Icon>,
    /// A second, quieter line under the text (`detail`): where it happened,
    /// in the theme's dim colour.
    pub detail: Option<String>,
    pub level: Level,
    pub expires: Instant,
    /// When `expires` was set: a hold that began earlier (see
    /// [`Toasts::hold`]) took none of this toast's time before it.
    timed_at: Instant,
}

/// A toast's mark, and the style it is drawn in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icon {
    pub text: String,
    pub style: crate::bar::Style,
}

/// Which part of a toast a laid-out line is: its text (the icon starts the
/// first) or its detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Text,
    Detail,
}

/// One row of a toast, as [`Toasts::layout`] lays it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub part: Part,
}

/// The most rows a detail takes: where something happened, or what to do
/// about it (a missing theme role's fix, with an example, takes four).
const DETAIL_LINES: usize = 4;

#[derive(Debug, Default)]
pub struct Toasts {
    list: Vec<Toast>,
    next_id: u64,
    /// The pointer is on a toast since then: no toast's time runs.
    held_since: Option<Instant>,
}

impl Toasts {
    /// Its id, or `None` when there was nothing to say (blank text).
    pub fn push(
        &mut self,
        text: impl Into<String>,
        level: Level,
        timeout: Duration,
        now: Instant,
    ) -> Option<u64> {
        self.push_from(None, text, level, timeout, now)
    }

    /// A toast with its sender: `source: text`, the source shortened first.
    pub fn push_from(
        &mut self,
        source: Option<String>,
        text: impl Into<String>,
        level: Level,
        timeout: Duration,
        now: Instant,
    ) -> Option<u64> {
        let text: String = text.into();
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let source = source
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.next_id += 1;
        self.list.push(Toast {
            id: self.next_id,
            source,
            text: text.to_string(),
            icon: None,
            detail: None,
            level,
            expires: now + timeout,
            timed_at: now,
        });
        if self.list.len() > MAX_SHOWN {
            self.list.remove(0);
        }
        Some(self.next_id)
    }

    /// A toast with a mark before its text and a detail under it; either may
    /// be absent, and a blank one is.
    pub fn push_rich(
        &mut self,
        text: impl Into<String>,
        icon: Option<Icon>,
        detail: Option<String>,
        level: Level,
        timeout: Duration,
        now: Instant,
    ) -> Option<u64> {
        let id = self.push(text, level, timeout, now)?;
        let t = self.list.last_mut().expect("just pushed");
        t.icon = icon.filter(|i| !i.text.trim().is_empty());
        t.detail = detail
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty());
        Some(id)
    }

    /// A toast that stays until it is changed or dismissed (a job's
    /// progress): its id, for `set`. Blank text pushes nothing and gets 0,
    /// an id no toast has, so a `set` on it fails and the caller pushes again
    /// rather than rewriting the toast pushed before.
    pub fn push_sticky(&mut self, text: impl Into<String>, now: Instant) -> u64 {
        // A day stands in for "until changed": the job changes it long before.
        self.push(text, Level::Normal, Duration::from_secs(86_400), now)
            .unwrap_or(0)
    }

    /// Change a toast in place: its text, its level, and how long it has
    /// left from now. False if it is gone (dismissed, or pushed out).
    pub fn set(
        &mut self,
        id: u64,
        text: impl Into<String>,
        level: Level,
        timeout: Duration,
        now: Instant,
    ) -> bool {
        let Some(t) = self.list.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        t.text = text.into();
        t.level = level;
        t.expires = now + timeout;
        t.timed_at = now;
        true
    }

    /// The id the last push got.
    pub fn last_id(&self) -> u64 {
        self.next_id
    }

    /// Dismiss the toasts whose text starts with `prefix`; true if any went.
    pub fn dismiss_text_prefix(&mut self, prefix: &str) -> bool {
        let before = self.list.len();
        self.list.retain(|t| !t.text.starts_with(prefix));
        self.gone_since(before)
    }

    pub fn contains(&self, id: u64) -> bool {
        self.list.iter().any(|t| t.id == id)
    }

    /// Whether toasts went since there were `before`. The last one takes the
    /// hold with it, or the next toast would come up held with no pointer
    /// on it.
    fn gone_since(&mut self, before: usize) -> bool {
        if self.list.is_empty() {
            self.held_since = None;
        }
        self.list.len() != before
    }

    /// Stop every toast's time, or let it run again with what each had left.
    /// All of them and not only the one under the pointer: one going above it
    /// would move it out from under the pointer, and a click meant for it
    /// would land on another.
    pub fn hold(&mut self, on: bool, now: Instant) {
        if on {
            if !self.list.is_empty() {
                self.held_since.get_or_insert(now);
            }
        } else if let Some(since) = self.held_since.take() {
            for t in &mut self.list {
                t.expires += now.saturating_duration_since(since.max(t.timed_at));
            }
        }
    }

    /// Drop expired toasts; true if any went.
    pub fn expire(&mut self, now: Instant) -> bool {
        if self.held_since.is_some() {
            return false;
        }
        let before = self.list.len();
        self.list.retain(|t| t.expires > now);
        self.list.len() != before
    }

    /// `None` while held: a deadline that passes and expires nothing would
    /// spin the event loop.
    pub fn next_expiry(&self) -> Option<Instant> {
        if self.held_since.is_some() {
            return None;
        }
        self.list.iter().map(|t| t.expires).min()
    }

    pub fn dismiss(&mut self, id: u64) -> bool {
        let before = self.list.len();
        self.list.retain(|t| t.id != id);
        self.gone_since(before)
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Whether a toast up says `text` somewhere in it.
    #[cfg(test)]
    pub fn says(&self, text: &str) -> bool {
        self.list.iter().any(|t| t.text.contains(text))
    }

    /// Where each toast goes on a screen of `screen`, newest on top, stacked down
    /// the right edge from `top`. Returns each toast with its box and its lines.
    pub fn layout(&self, screen: Rect, top: u16) -> Vec<(&Toast, Rect, Vec<Line>)> {
        self.layout_at(screen, (top, screen.bottom()), Corner::TopRight)
    }

    /// [`layout`] in a corner of the area between rows `top` and `bottom`
    /// (card c430): the newest nearest the corner, the rest stacked away
    /// from it, toward the middle for `Top` and `Bottom`.
    pub fn layout_at(
        &self,
        screen: Rect,
        (top, bottom): (u16, u16),
        corner: Corner,
    ) -> Vec<(&Toast, Rect, Vec<Line>)> {
        let max_w = (screen.w * 2 / 5)
            .clamp(20, 60)
            .min(screen.w.saturating_sub(2));
        let inner_max = max_w.saturating_sub(4) as usize;
        let down = matches!(corner, Corner::TopLeft | Corner::TopRight | Corner::Top);
        let mut y = if down { top } else { bottom };
        let mut out = Vec::new();
        for t in self.list.iter().rev() {
            let mut lines = toast_lines(t, inner_max.max(1));
            // Short of room, the detail gives up its rows before the toast
            // is left out: what happened matters more than where or how to
            // fix it, and a four-row detail must not hide a toast on a short
            // screen that showed it when details took two.
            let room = if down {
                bottom.saturating_sub(y)
            } else {
                y.saturating_sub(top)
            } as usize;
            let text_rows = lines.iter().filter(|l| l.part == Part::Text).count();
            if lines.len() + 2 > room && text_rows + 2 <= room {
                let cut = lines.len() > room - 2;
                lines.truncate(room - 2);
                if cut && let Some(last) = lines.last_mut().filter(|l| l.part == Part::Detail) {
                    let keep = inner_max.max(1).saturating_sub(1);
                    let mut s: String = String::new();
                    for c in last.text.chars() {
                        if width(&format!("{s}{c}")) > keep {
                            break;
                        }
                        s.push(c);
                    }
                    last.text = format!("{}…", s.trim_end());
                }
            }
            let text_w = lines.iter().map(|l| width(&l.text)).max().unwrap_or(0) as u16;
            let w = (text_w + 4).max(20).min(max_w);
            let h = lines.len() as u16 + 2;
            let ty = if down {
                if y + h > bottom {
                    break;
                }
                y
            } else {
                if y < top + h {
                    break;
                }
                y - h
            };
            let x = match corner {
                Corner::TopLeft | Corner::BottomLeft => screen.x + 1,
                Corner::Top | Corner::Bottom => screen.x + screen.w.saturating_sub(w) / 2,
                _ => screen.right().saturating_sub(w + 1),
            };
            out.push((t, Rect::new(x, ty, w, h), lines));
            y = if down { y + h } else { y - h };
        }
        out
    }
}

/// Where toasts stack (`toasts.position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    #[default]
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
    Top,
    Bottom,
}

/// Every row of a toast: its text after its icon, the text's later rows
/// lined up under the first's text rather than under the icon, then its
/// detail.
fn toast_lines(t: &Toast, cols: usize) -> Vec<Line> {
    let icon_w = t.icon.as_ref().map_or(0, |i| width(&i.text) + 1);
    let body = lines(
        t.source.as_deref(),
        &t.text,
        cols.saturating_sub(icon_w).max(1),
    );
    let mut out: Vec<Line> = body
        .into_iter()
        .enumerate()
        .map(|(i, l)| Line {
            text: match (&t.icon, i) {
                (Some(icon), 0) => format!("{} {l}", icon.text),
                (Some(_), _) => format!("{}{l}", " ".repeat(icon_w)),
                (None, _) => l,
            },
            part: Part::Text,
        })
        .collect();
    if let Some(d) = &t.detail {
        out.extend(wrap(d, cols, DETAIL_LINES).into_iter().map(|text| Line {
            text,
            part: Part::Detail,
        }));
    }
    out
}

/// A toast's lines: `source: text` wrapped to three, if that fits whole;
/// else the source cut in the middle to one line, and the text on the other
/// two.
fn lines(source: Option<&str>, text: &str, cols: usize) -> Vec<String> {
    const MAX: usize = 3;
    let Some(source) = source else {
        return wrap(text, cols, MAX);
    };
    let whole = wrap(&format!("{source}: {text}"), cols, MAX + 1);
    if whole.len() <= MAX {
        return whole;
    }
    let mut out = vec![format!("{}:", middle_cut(source, cols.saturating_sub(1)))];
    out.extend(wrap(text, cols, MAX - 1));
    out
}

/// `s` in `cols` cells, its middle replaced by an ellipsis when it does not
/// fit: a title's ends (the host, the directory) say the most.
fn middle_cut(s: &str, cols: usize) -> String {
    if width(s) <= cols {
        return s.to_string();
    }
    if cols == 0 {
        return String::new();
    }
    let keep = cols - 1;
    let (mut head, mut head_w) = (String::new(), 0);
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if head_w + cw > keep / 2 {
            break;
        }
        head.push(c);
        head_w += cw;
    }
    let (mut tail, mut tail_w) = (Vec::new(), 0);
    for c in s.chars().rev() {
        let cw = c.width().unwrap_or(0);
        if head_w + tail_w + cw > keep {
            break;
        }
        tail.push(c);
        tail_w += cw;
    }
    head.push('…');
    head.extend(tail.into_iter().rev());
    head
}

fn width(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Word-wrap to `cols`, at most `max_lines`, the last one cut with an ellipsis
/// if text remains. Words longer than a line are broken.
pub fn wrap(text: &str, cols: usize, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0;
    let flush = |lines: &mut Vec<String>, cur: &mut String, cur_w: &mut usize| {
        lines.push(std::mem::take(cur));
        *cur_w = 0;
    };
    for word in text.split_whitespace() {
        let ww = width(word);
        if cur_w > 0 && cur_w + 1 + ww > cols {
            flush(&mut lines, &mut cur, &mut cur_w);
        }
        if cur_w > 0 {
            cur.push(' ');
            cur_w += 1;
        }
        for c in word.chars() {
            let cw = c.width().unwrap_or(0);
            if cur_w + cw > cols {
                flush(&mut lines, &mut cur, &mut cur_w);
            }
            cur.push(c);
            cur_w += cw;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        let last = lines.last_mut().expect("max_lines > 0");
        while width(last) + 1 > cols {
            last.pop();
        }
        last.push('…');
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 30,
    };

    #[test]
    fn toasts_expire_and_report_the_next_expiry() {
        let now = Instant::now();
        let mut t = Toasts::default();
        t.push("a", Level::Normal, Duration::from_secs(1), now);
        t.push("b", Level::Urgent, Duration::from_secs(5), now);
        assert_eq!(t.next_expiry(), Some(now + Duration::from_secs(1)));
        assert!(t.expire(now + Duration::from_secs(2)));
        assert!(!t.expire(now + Duration::from_secs(2)));
        assert_eq!(t.layout(SCREEN, 0).len(), 1);
        assert!(t.expire(now + Duration::from_secs(6)));
        assert!(t.is_empty());
    }

    #[test]
    fn held_toasts_keep_the_time_they_had_left() {
        let now = Instant::now();
        let s = Duration::from_secs;
        let mut t = Toasts::default();
        t.hold(true, now);
        t.push("a", Level::Normal, s(5), now);
        assert_eq!(t.next_expiry(), Some(now + s(5)), "nothing to hold then");
        t.hold(true, now + s(3));
        t.hold(true, now + s(50)); // still on it: the hold began at 3
        assert_eq!(t.next_expiry(), None);
        assert!(!t.expire(now + s(60)));
        // One that came during the hold loses none of its own time to it.
        let b = t.push("b", Level::Normal, s(10), now + s(90)).unwrap();
        t.hold(false, now + s(100));
        t.hold(false, now + s(101)); // no hold to end twice
        assert_eq!(t.next_expiry(), Some(now + s(102)));
        assert!(t.expire(now + s(102)));
        assert_eq!(t.next_expiry(), Some(now + s(110)));
        // The last one dismissed ends the hold.
        t.hold(true, now + s(103));
        assert!(t.dismiss(b));
        t.push("c", Level::Normal, s(5), now + s(104));
        assert_eq!(t.next_expiry(), Some(now + s(109)));
    }

    #[test]
    fn a_sticky_toast_stays_until_it_is_changed() {
        let now = Instant::now();
        let mut t = Toasts::default();
        let id = t.push_sticky("updating", now);
        assert_eq!(id, t.last_id());
        assert!(
            !t.expire(now + Duration::from_secs(3600)),
            "an hour on, still there"
        );
        // `set` rewrites it in place and gives it a new deadline from now.
        let later = now + Duration::from_secs(10);
        assert!(t.set(id, "updated", Level::Urgent, Duration::from_secs(2), later));
        let shown = t.layout(SCREEN, 0);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].0.text, "updated");
        assert_eq!(shown[0].0.level, Level::Urgent);
        assert_eq!(t.next_expiry(), Some(later + Duration::from_secs(2)));
        assert!(t.expire(later + Duration::from_secs(3)));
        // Gone, `set` says so, and the caller pushes a new one.
        assert!(!t.set(id, "again", Level::Normal, DEFAULT_TIMEOUT, later));
    }

    #[test]
    fn a_blank_sticky_toast_never_takes_over_the_one_before() {
        let now = Instant::now();
        let mut t = Toasts::default();
        let other = t
            .push("someone else's", Level::Normal, DEFAULT_TIMEOUT, now)
            .unwrap();
        let id = t.push_sticky("  ", now);
        assert_ne!(id, other);
        assert!(!t.set(id, "progress", Level::Normal, DEFAULT_TIMEOUT, now));
        assert_eq!(t.layout(SCREEN, 0)[0].0.text, "someone else's");
    }

    #[test]
    fn empty_text_is_not_a_toast_and_old_ones_make_room() {
        let now = Instant::now();
        let mut t = Toasts::default();
        t.push("   ", Level::Normal, DEFAULT_TIMEOUT, now);
        assert!(t.is_empty());
        for i in 0..8 {
            t.push(format!("t{i}"), Level::Normal, DEFAULT_TIMEOUT, now);
        }
        let texts: Vec<&str> = t
            .layout(SCREEN, 0)
            .iter()
            .map(|(t, _, _)| t.text.as_str())
            .collect();
        assert_eq!(texts, ["t7", "t6", "t5", "t4", "t3"]);
    }

    #[test]
    fn layout_stacks_newest_first_at_the_right_edge() {
        let now = Instant::now();
        let mut t = Toasts::default();
        t.push("first", Level::Normal, DEFAULT_TIMEOUT, now);
        t.push("second", Level::Normal, DEFAULT_TIMEOUT, now);
        let l = t.layout(SCREEN, 1);
        assert_eq!(l[0].0.text, "second");
        assert_eq!(l[0].1.y, 1);
        assert_eq!(l[1].1.y, 1 + l[0].1.h);
        assert_eq!(l[0].1.right(), SCREEN.right() - 1);
        let id = l[1].0.id;
        assert!(t.dismiss(id));
        assert_eq!(t.layout(SCREEN, 1).len(), 1);
    }

    #[test]
    fn toasts_stack_from_any_corner() {
        let now = Instant::now();
        let mut t = Toasts::default();
        t.push("first", Level::Normal, DEFAULT_TIMEOUT, now);
        t.push("second", Level::Normal, DEFAULT_TIMEOUT, now);
        let bottom = SCREEN.bottom() - 1;
        // Bottom left: the newest on the bottom row, the next above it.
        let l = t.layout_at(SCREEN, (0, bottom), Corner::BottomLeft);
        assert_eq!(l[0].0.text, "second");
        assert_eq!(l[0].1.bottom(), bottom);
        assert_eq!(l[1].1.bottom(), l[0].1.y);
        assert_eq!(l[0].1.x, SCREEN.x + 1);
        // Top: centred, stacking down.
        let l = t.layout_at(SCREEN, (0, bottom), Corner::Top);
        assert_eq!(l[0].1.y, 0);
        let mid = l[0].1.x + l[0].1.w / 2;
        assert!(mid.abs_diff(SCREEN.w / 2) <= 1);
    }

    #[test]
    fn an_icon_leads_the_text_and_a_detail_follows_it() {
        let now = Instant::now();
        let mut t = Toasts::default();
        let tick = Icon {
            text: "✓".into(),
            style: crate::bar::Style::Accent,
        };
        t.push_rich(
            "cargo build --release 38s",
            Some(tick.clone()),
            Some("  workspace 3 · vps ".into()),
            Level::Normal,
            DEFAULT_TIMEOUT,
            now,
        );
        let l = t.layout(SCREEN, 0);
        let (toast, r, lines) = &l[0];
        assert_eq!(toast.icon.as_ref(), Some(&tick));
        assert_eq!(
            lines,
            &[
                Line {
                    text: "✓ cargo build --release 38s".into(),
                    part: Part::Text
                },
                Line {
                    text: "workspace 3 · vps".into(),
                    part: Part::Detail
                },
            ]
        );
        assert_eq!(r.h, 4, "two rows between the borders");
    }

    #[test]
    fn a_wrapped_text_lines_up_under_itself_not_under_the_icon() {
        let now = Instant::now();
        let mut t = Toasts::default();
        let icon = Icon {
            text: "✓".into(),
            style: crate::bar::Style::Accent,
        };
        // 20 columns of screen: an 18-wide toast, 14 inside, 12 after the icon.
        let narrow = Rect::new(0, 0, 20, 10);
        t.push_rich(
            "aaaa bbbb cccc dddd",
            Some(icon),
            Some(" ".into()),
            Level::Normal,
            DEFAULT_TIMEOUT,
            now,
        );
        let l = t.layout(narrow, 0);
        let texts: Vec<&str> = l[0].2.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["✓ aaaa bbbb", "  cccc dddd"]);
        assert!(l[0].0.detail.is_none(), "a blank detail is none");
    }

    #[test]
    fn a_short_screen_cuts_the_detail_before_it_drops_the_toast() {
        let now = Instant::now();
        let mut t = Toasts::default();
        t.push_rich(
            "done",
            None,
            Some("one two three four five six seven eight nine ten ".repeat(4)),
            Level::Normal,
            DEFAULT_TIMEOUT,
            now,
        );
        // Five rows: two for the border, one for the text, two of detail.
        let l = t.layout(Rect::new(0, 0, 40, 5), 0);
        assert_eq!(l.len(), 1, "shown, not left out");
        let lines = &l[0].2;
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "done");
        assert!(lines[2].text.ends_with('…'), "{:?}", lines[2]);
        // No room for the text itself: left out, as before.
        assert!(t.layout(Rect::new(0, 0, 40, 2), 0).is_empty());
    }

    #[test]
    fn a_long_detail_takes_four_rows_at_most() {
        let now = Instant::now();
        let mut t = Toasts::default();
        t.push_rich(
            "done",
            None,
            Some("one two three four five six seven eight nine ten ".repeat(4)),
            Level::Normal,
            DEFAULT_TIMEOUT,
            now,
        );
        let lines = &t.layout(Rect::new(0, 0, 40, 10), 0)[0].2;
        let detail: Vec<&Line> = lines.iter().filter(|l| l.part == Part::Detail).collect();
        assert_eq!(detail.len(), DETAIL_LINES);
        assert!(detail[DETAIL_LINES - 1].text.ends_with('…'));
        assert_eq!(lines[0].text, "done", "no icon, no indent");
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("build done in 3s", 10, 3), ["build done", "in 3s"]);
        assert_eq!(wrap("abcdefghijkl", 5, 3), ["abcde", "fghij", "kl"]);
        let cut = wrap("one two three four five six seven", 9, 2);
        assert_eq!(cut.len(), 2);
        assert!(cut[1].ends_with('…'));
        assert_eq!(wrap("日本語テキスト", 6, 3), ["日本語", "テキス", "ト"]);
    }

    /// A notifying pane deep in a directory tree: its title once filled all
    /// three lines and the ellipsis ate the message.
    #[test]
    fn a_long_source_is_cut_before_the_message_is() {
        let src = "me@host:/tmp/claude-1000/-home-me-projects-ranma/321e726c-1570-4e8a-b0ed-cbf2164afc9e/scratchpad/ranma-wsl";
        let l = lines(Some(src), "osc-toast-ok", 30);
        assert_eq!(l.len(), 2);
        assert!(
            l[0].starts_with("me@host:/tmp/") && l[0].ends_with("ranma-wsl:"),
            "{l:?}"
        );
        assert!(l[0].contains('…'));
        assert!(width(&l[0]) <= 30);
        assert_eq!(l[1], "osc-toast-ok");
        // What fits whole is left whole.
        assert_eq!(
            lines(Some("me@host:~"), "build done", 40),
            ["me@host:~: build done"]
        );
        assert_eq!(lines(None, "build done", 40), ["build done"]);
        // A long message still gets two lines under the cut source.
        let long = lines(Some(src), &"word ".repeat(40), 30);
        assert_eq!(long.len(), 3);
        assert!(long[2].ends_with('…'));
        assert_eq!(
            middle_cut("日本語テキスト", 6),
            "日…ト",
            "wide characters count two cells"
        );
    }
}
