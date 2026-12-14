//! The bar on the left or right: how modules stack in a column (DESIGN.md,
//! "The bar on a side"; the brief is `doc/briefs/SIDE_BAR.md`).
//!
//! Pure: what each module shows comes in as blocks, pieces with their cells
//! come out, so what gives way as rows run out is one list, tested here.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::bar::{self, Piece, Segment, Style};

/// Cells between two modules on one line, at least.
const APART: usize = 2;

/// One line of a list: a workspace, a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Drawn from the mark's column, the first one.
    pub pieces: Segment,
    /// What it comes down to when rows run out: several share a line.
    pub short: Piece,
    /// The line is filled to its end in its last piece's style.
    pub filled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// A module's text: it shares a line with the next when both fit.
    Text(Segment),
    /// Modules that keep to lines of their own, the separator between two on
    /// one line.
    Group(Vec<Segment>, Option<Piece>),
    /// A line each, a blank line around them.
    Rows(Vec<Row>),
    /// Text that wraps at spaces: the title, a message.
    Wrap(Piece),
    /// The `separator` module: a rule across, between two that show.
    Rule(Style),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub body: Body,
    /// What it gives way at; none is never dropped.
    pub priority: Option<u8>,
}

impl Block {
    pub fn is_empty(&self) -> bool {
        match &self.body {
            Body::Text(s) => bar::width(s) == 0,
            Body::Group(s, _) => s.iter().all(|s| bar::width(s) == 0),
            Body::Rows(r) => r.is_empty(),
            Body::Wrap(p) => p.text.trim().is_empty(),
            Body::Rule(_) => false,
        }
    }
}

/// The column's measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    /// The whole bar, its gutter included.
    pub width: u16,
    pub rows: u16,
    /// On the right: the gutter comes first.
    pub right: bool,
    /// The most lines the title takes.
    pub title_lines: usize,
}

impl Look {
    /// The gutter: the column against the panes.
    pub fn gutter(&self) -> u16 {
        if self.right {
            0
        } else {
            self.width.saturating_sub(1)
        }
    }
    /// The first column of the content: the workspaces' marks.
    fn mark(&self) -> u16 {
        u16::from(self.right)
    }
    /// The cells between the gutter and the screen's edge.
    fn content(&self) -> usize {
        self.width.saturating_sub(1) as usize
    }
    /// Text keeps a cell off the screen's edge.
    fn text_x(&self) -> u16 {
        1
    }
    pub fn room(&self) -> usize {
        self.width.saturating_sub(2) as usize
    }
}

/// What has given way so far.
#[derive(Debug, Clone, Copy)]
struct Give {
    gaps: bool,
    title_lines: usize,
    /// Modules are cut to half a line, so that two always share one.
    tight: bool,
    /// Lists are their short forms, several to a line.
    short: bool,
}

type Line = Vec<(u16, Piece)>;

/// Place the three sections: the first from the top, the last up from the
/// bottom, the middle one centred on the screen where it fits and pushed
/// aside otherwise. In order, as rows run out: the blank lines, the title's
/// lines down to one, lines of one's own, modules by priority, the names in
/// lists, then the title whole. Past that the bottom keeps its rows.
pub fn lay_out(mut sections: [Vec<Block>; 3], look: &Look) -> Vec<(u16, u16, Piece)> {
    let rows = look.rows as usize;
    if rows == 0 || look.width < 3 {
        return Vec::new();
    }
    let mut give = Give {
        gaps: true,
        title_lines: look.title_lines.max(1),
        tight: false,
        short: false,
    };
    let built = loop {
        for s in &mut sections {
            s.retain(|b| !b.is_empty());
        }
        let built = sections.each_ref().map(|s| lines(s, look, give));
        let shown = built.iter().filter(|b| !b.is_empty()).count();
        let gaps = if give.gaps {
            shown.saturating_sub(1)
        } else {
            0
        };
        if built.iter().map(Vec::len).sum::<usize>() + gaps <= rows {
            break built;
        }
        if give.gaps {
            give.gaps = false;
        } else if give.title_lines > 1 {
            give.title_lines -= 1;
        } else if !give.tight {
            give.tight = true;
        } else if let Some((i, k)) = lowest(&sections) {
            sections[i].remove(k);
        } else if !give.short {
            give.short = true;
        } else if !sections[1].is_empty() {
            sections[1].clear();
        } else {
            break built;
        }
    };
    let [top, middle, bottom] = built;
    let bottom_at = rows.saturating_sub(bottom.len());
    let top_len = top.len().min(bottom_at);
    let mut out = Vec::new();
    let mut put = |at: usize, lines: Vec<Line>| {
        for (i, l) in lines.into_iter().enumerate() {
            out.extend(l.into_iter().map(|(x, p)| (x, (at + i) as u16, p)));
        }
    };
    let air = usize::from(give.gaps);
    let lo = top_len + if top_len > 0 { air } else { 0 };
    let hi = bottom_at.saturating_sub(if bottom.is_empty() { 0 } else { air });
    let mid_at = (rows.saturating_sub(middle.len()) / 2)
        .min(hi.saturating_sub(middle.len()))
        .max(lo);
    put(0, top.into_iter().take(top_len).collect());
    put(mid_at, middle);
    put(bottom_at, bottom.into_iter().take(rows).collect());
    out
}

/// The block that goes next: the lowest priority, a tie the first.
fn lowest(sections: &[Vec<Block>; 3]) -> Option<(usize, usize)> {
    sections
        .iter()
        .enumerate()
        .flat_map(|(i, s)| {
            s.iter()
                .enumerate()
                .filter_map(move |(k, b)| b.priority.map(|p| (p, i, k)))
        })
        .min()
        .map(|(_, i, k)| (i, k))
}

/// A section's lines.
fn lines(blocks: &[Block], look: &Look, give: Give) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    // A blank line is wanted before the next thing drawn.
    let mut gap = false;
    let mut texts: Vec<Segment> = Vec::new();
    let mut rule: Option<Style> = None;
    let flush = |texts: &mut Vec<Segment>, out: &mut Vec<Line>| {
        out.extend(pack(std::mem::take(texts), None, look, give.tight));
    };
    for b in blocks {
        if let Body::Rule(st) = &b.body {
            flush(&mut texts, &mut out);
            // Only between two that show, and several in a row are one.
            rule = (!out.is_empty()).then_some(*st);
            continue;
        }
        if let Some(st) = rule.take() {
            gap = false;
            out.push(vec![(
                look.text_x(),
                Piece::new("─".repeat(look.room()), st),
            )]);
        }
        if let Body::Text(s) = &b.body {
            if std::mem::take(&mut gap) && give.gaps && !out.is_empty() {
                out.push(Vec::new());
            }
            texts.push(s.clone());
            continue;
        }
        flush(&mut texts, &mut out);
        let listed = matches!(b.body, Body::Rows(_));
        let after_rule = out
            .last()
            .is_some_and(|l| matches!(l.as_slice(), [(_, p)] if p.text.starts_with('─')));
        if (std::mem::take(&mut gap) || listed) && give.gaps && !out.is_empty() && !after_rule {
            out.push(Vec::new());
        }
        match &b.body {
            Body::Group(segs, sep) => {
                out.extend(pack(segs.clone(), sep.as_ref(), look, give.tight));
            }
            Body::Rows(rows) if give.short => out.extend(short_rows(rows, look)),
            Body::Rows(rows) => out.extend(rows.iter().map(|r| full_row(r, look))),
            Body::Wrap(p) => out.extend(
                wrap(&p.text, look.room(), give.title_lines)
                    .into_iter()
                    .map(|text| vec![(look.text_x(), Piece { text, ..p.clone() })]),
            ),
            Body::Text(_) | Body::Rule(_) => unreachable!("taken above"),
        }
        gap = listed;
    }
    flush(&mut texts, &mut out);
    out
}

/// Segments two to a line where both fit: the second from the line's half,
/// so that columns line up, or just after the first when that is longer.
fn pack(segs: Vec<Segment>, sep: Option<&Piece>, look: &Look, tight: bool) -> Vec<Line> {
    let room = look.room();
    let half = room / 2;
    let mut out: Vec<Line> = Vec::new();
    // Where the last line's text ends, while it can still take a second.
    let mut open: Option<usize> = None;
    let place = |line: &mut Line, at: usize, s: Segment| {
        let mut x = at;
        for p in s {
            let w = p.text.width();
            line.push((look.text_x() + x as u16, p));
            x += w;
        }
    };
    let apart = sep.map_or(APART, |p| p.text.width().max(1));
    for s in segs.into_iter().filter(|s| bar::width(s) > 0) {
        let most = if tight { half.saturating_sub(1) } else { room };
        let s = bar::sized(s, None, Some(most.max(1)));
        let w = bar::width(&s);
        if let (Some(end), Some(line)) = (open, out.last_mut()) {
            let at = if sep.is_some() {
                end + apart
            } else {
                half.max(end + apart)
            };
            let at = if at + w > room { end + apart } else { at };
            if at + w <= room {
                if let Some(p) = sep {
                    line.push((look.text_x() + end as u16, p.clone()));
                }
                place(line, at, s);
                // A group's lines take as many as fit.
                open = sep.map(|_| at + w);
                continue;
            }
        }
        let mut line = Vec::new();
        place(&mut line, 0, s);
        out.push(line);
        open = Some(w);
    }
    out
}

fn full_row(r: &Row, look: &Look) -> Line {
    let room = look.content();
    let pieces = bar::sized(r.pieces.clone(), None, Some(room));
    let mut x = 0;
    let mut line: Line = Vec::new();
    for p in pieces {
        let w = p.text.width();
        line.push((look.mark() + x as u16, p));
        x += w;
    }
    if r.filled
        && x < room
        && let Some((_, last)) = line.last().cloned()
    {
        line.push((
            look.mark() + x as u16,
            Piece {
                text: " ".repeat(room - x),
                ..last
            },
        ));
    }
    line
}

fn short_rows(rows: &[Row], look: &Look) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let mut x = usize::MAX;
    for r in rows {
        let w = r.short.text.width();
        if x.saturating_add(w) > look.content() {
            out.push(Vec::new());
            x = 0;
        }
        if let Some(l) = out.last_mut() {
            l.push((look.mark() + x as u16, r.short.clone()));
        }
        x += w;
    }
    out
}

/// `text` over at most `most` lines of `room` cells, broken at spaces (a
/// longer word after a `/`, a path's, else where it must be), the last cut
/// with `…`.
pub fn wrap(text: &str, room: usize, most: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if room == 0 || most == 0 {
        return out;
    }
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_string();
        if !line.is_empty() {
            if line.width() + 1 + word.width() <= room {
                line.push(' ');
                line.push_str(&word);
                continue;
            }
            out.push(std::mem::take(&mut line));
        }
        while word.width() > room {
            let mut head = clip(&word, room);
            if let Some(i) = head.rfind('/').filter(|i| *i > 0) {
                head.truncate(i + 1);
            }
            if head.is_empty() {
                // A character wider than the room itself.
                word.clear();
                break;
            }
            word = word[head.len()..].to_string();
            out.push(head);
        }
        line = word;
    }
    if !line.is_empty() {
        out.push(line);
    }
    if out.len() > most {
        out.truncate(most);
        if let Some(last) = out.last_mut() {
            *last = format!("{}…", clip(last, room - 1).trim_end());
        }
    }
    out
}

/// As much of `s` as fits in `w` cells.
fn clip(s: &str, w: usize) -> String {
    let mut used = 0;
    s.chars()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= w
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Block {
        Block {
            body: Body::Text(vec![Piece::new(s, Style::Normal)]),
            priority: None,
        }
    }
    fn at(s: &str, p: u8) -> Block {
        Block {
            priority: Some(p),
            ..text(s)
        }
    }
    fn title(s: &str) -> Block {
        Block {
            body: Body::Wrap(Piece::new(s, Style::Normal)),
            priority: None,
        }
    }
    fn rows(names: &[&str]) -> Block {
        let rows = names
            .iter()
            .enumerate()
            .map(|(i, n)| Row {
                pieces: vec![Piece::new(format!(" {} {n}", i + 1), Style::WsOccupied)],
                short: Piece::new(format!(" {} ", i + 1), Style::WsOccupied),
                filled: i == 0,
            })
            .collect();
        Block {
            body: Body::Rows(rows),
            priority: None,
        }
    }
    fn look(rows: u16) -> Look {
        Look {
            width: 24,
            rows,
            right: false,
            title_lines: 3,
        }
    }
    /// The column as text, a row a line, its trailing blanks gone.
    fn drawn(sections: [Vec<Block>; 3], look: &Look) -> Vec<String> {
        let mut grid = vec![vec![' '; look.width as usize]; look.rows as usize];
        for (x, y, p) in lay_out(sections, look) {
            for (i, c) in p.text.chars().enumerate() {
                let cell = &mut grid[y as usize][x as usize + i];
                assert_eq!(*cell, ' ', "two pieces on one cell, row {y}");
                *cell = c;
            }
        }
        grid.iter()
            .map(|r| r.iter().collect::<String>().trim_end().to_string())
            .collect()
    }
    fn sample() -> [Vec<Block>; 3] {
        [
            vec![text("work"), rows(&["zsh", "nvim", "logs"])],
            vec![title("bar.rs (~/src/ranma/src) - NVIM")],
            vec![
                text("↓ 1.2M  ↑ 40K"),
                at("disk 61%", 10),
                at("main +2", 30),
                text("cpu 12%"),
                text("mem 24.1G"),
                text("Mon 14 Dec  10:45"),
            ],
        ]
    }

    /// The handoff's sidebar: the top down, the title in the middle, the
    /// modules up from the bottom, two to a line where both fit.
    #[test]
    fn the_sections_stand_at_the_top_the_middle_and_the_bottom() {
        let g = drawn(sample(), &look(20));
        assert_eq!(g[0], " work");
        assert_eq!(g[1], "");
        assert_eq!(&g[2..5], [" 1 zsh", " 2 nvim", " 3 logs"]);
        assert_eq!(&g[8..11], [" bar.rs", " (~/src/ranma/src) -", " NVIM"]);
        assert_eq!(
            &g[16..],
            [
                " ↓ 1.2M  ↑ 40K",
                " disk 61%   main +2",
                " cpu 12%    mem 24.1G",
                " Mon 14 Dec  10:45"
            ]
        );
    }

    #[test]
    fn the_right_side_keeps_its_gutter_by_the_panes() {
        let l = Look {
            right: true,
            ..look(20)
        };
        assert_eq!((l.gutter(), look(20).gutter()), (0, 23));
        let cells = lay_out(sample(), &l);
        assert!(
            cells.iter().all(|(x, _, _)| *x > 0),
            "nothing in the gutter"
        );
        assert!(
            cells
                .iter()
                .all(|(x, _, p)| *x as usize + p.text.width() <= 24)
        );
    }

    #[test]
    fn a_filled_row_reaches_the_gutter_and_no_further() {
        let cells = lay_out(sample(), &look(20));
        let end = cells
            .iter()
            .filter(|(_, y, _)| *y == 2)
            .map(|(x, _, p)| *x as usize + p.text.width())
            .max();
        assert_eq!(end, Some(23));
    }

    /// The handoff's order as rows run out.
    #[test]
    fn what_gives_way_as_rows_run_out() {
        // 11 rows of content and 3 blank ones; the blanks go first.
        let g = drawn(sample(), &look(11));
        assert!(g.iter().all(|l| !l.is_empty()), "{g:?}");
        // Then the title's lines.
        let g = drawn(sample(), &look(9));
        assert_eq!(g[4], " bar.rs…", "{g:?}");
        assert_eq!(g[5], " ↓ 1.2M  ↑ 40K");
        // Then modules are cut, two to a line.
        let g = drawn(sample(), &look(8));
        assert!(g[5].contains('…') && g[5].contains("disk 61%"), "{g:?}");
        // Then the lowest priority goes whole, and names after it.
        let g = drawn(sample(), &look(7)).join("\n");
        assert!(!g.contains("disk") && !g.contains("main"), "{g}");
        assert!(g.contains("nvim"), "{g}");
        let g = drawn(sample(), &look(5)).join("\n");
        assert!(g.contains(" 1  2  3"), "{g}");
        assert!(!g.contains("nvim"), "{g}");
        // With nothing left to give, the bottom keeps its rows.
        let g = drawn(sample(), &look(2)).join("\n");
        assert!(g.contains("mem"), "{g}");
        assert!(drawn(sample(), &look(0)).is_empty());
    }

    #[test]
    fn a_rule_stands_only_between_two_that_show() {
        let rule = || Block {
            body: Body::Rule(Style::Separator),
            priority: None,
        };
        let g = drawn(
            [
                vec![rule(), text("a"), rule(), rule(), text("b"), rule()],
                vec![],
                vec![],
            ],
            &look(6),
        );
        assert_eq!(g[0], " a");
        assert_eq!(g[1], format!(" {}", "─".repeat(22)));
        assert_eq!(g[2], " b");
        assert!(g[3..].iter().all(String::is_empty), "{g:?}");
    }

    #[test]
    fn a_group_keeps_to_its_lines_with_its_separator() {
        let group = Block {
            body: Body::Group(
                ["cpu 12%", "mem 9G", "swap 100%"]
                    .map(|s| vec![Piece::new(s, Style::Normal)])
                    .to_vec(),
                Some(Piece::new(" | ", Style::Dim)),
            ),
            priority: None,
        };
        let g = drawn(
            [vec![text("x"), group, text("y")], vec![], vec![]],
            &look(6),
        );
        assert_eq!(&g[..4], [" x", " cpu 12% | mem 9G", " swap 100%", " y"]);
    }

    #[test]
    fn text_wraps_at_spaces_and_is_cut_at_the_last_line() {
        assert_eq!(wrap("one two three", 7, 3), ["one two", "three"]);
        assert_eq!(wrap("one two three", 7, 1), ["one tw…"]);
        assert_eq!(wrap("abcdefghij", 4, 3), ["abcd", "efgh", "ij"]);
        assert_eq!(
            wrap("me@pc:~/projects/ranma-bar", 10, 3),
            ["me@pc:~/", "projects/", "ranma-bar"]
        );
        assert_eq!(wrap("日本語", 4, 2), ["日本", "語"]);
        assert!(wrap("日", 1, 2).is_empty());
        assert!(wrap("x", 0, 2).is_empty());
    }
}
