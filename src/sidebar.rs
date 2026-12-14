//! The bar on the left or right: how modules stack in a column (DESIGN.md,
//! "The bar on a side"; the brief is `doc/briefs/done/SIDE_BAR.md`).
//!
//! Pure: what each module shows comes in as blocks, pieces with their cells
//! come out, so what gives way as rows run out is one list, tested here.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::bar::{self, Piece, Segment, Style};
use crate::theme::Color;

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
    /// Off the focus's path, under a holder: it folds into that one before
    /// anything loses its name.
    pub folds: bool,
}

/// `join = "arrows"`: what a module's line of pills goes on with, and the
/// ground it is drawn from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrow {
    pub glyph: String,
    pub ground: Option<Color>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// A module's text: it shares a line with the next when both fit.
    Text(Segment, Option<Arrow>),
    /// Lines of their own: a group's, [`gather`]ed.
    Lines(Vec<(Segment, Option<Arrow>)>),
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
            Body::Text(s, _) => bar::width(s) == 0,
            Body::Lines(l) => l.iter().all(|(s, _)| bar::width(s) == 0),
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
        } else if fold(&mut sections) {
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

/// Fold the lists' rows that fold; false with none left.
fn fold(sections: &mut [Vec<Block>; 3]) -> bool {
    let mut any = false;
    for b in sections.iter_mut().flatten() {
        if let Body::Rows(r) = &mut b.body {
            let had = r.len();
            r.retain(|r| !r.folds);
            any |= r.len() < had;
        }
    }
    any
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
    let mut texts: Vec<(Segment, Option<Arrow>)> = Vec::new();
    let mut rule: Option<Style> = None;
    let flush = |texts: &mut Vec<(Segment, Option<Arrow>)>, out: &mut Vec<Line>| {
        out.extend(pack(std::mem::take(texts), look, give.tight));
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
        if let Body::Text(s, arrow) = &b.body {
            if std::mem::take(&mut gap) && give.gaps && !out.is_empty() {
                out.push(Vec::new());
            }
            texts.push((s.clone(), arrow.clone()));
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
            Body::Lines(l) => {
                out.extend(l.iter().flat_map(|l| pack(vec![l.clone()], look, false)));
            }
            Body::Rows(rows) if give.short => out.extend(short_rows(rows, look)),
            Body::Rows(rows) => out.extend(rows.iter().map(|r| full_row(r, look))),
            Body::Wrap(p) => out.extend(
                wrap(&p.text, look.room(), give.title_lines)
                    .into_iter()
                    .map(|text| vec![(look.text_x(), Piece { text, ..p.clone() })]),
            ),
            Body::Text(..) | Body::Rule(_) => unreachable!("taken above"),
        }
        gap = listed;
    }
    flush(&mut texts, &mut out);
    out
}

/// Segments two to a line where both fit: the second from the line's half,
/// so that columns line up, or just after the first when that is longer.
/// Pills joined by arrows abut instead, each arrow in the grounds either side
/// of it, the last onto the bar's.
fn pack(segs: Vec<(Segment, Option<Arrow>)>, look: &Look, tight: bool) -> Vec<Line> {
    let room = look.room();
    let half = room / 2;
    let mut out: Vec<Line> = Vec::new();
    // Where the last line's text ends, while it can still take a second.
    let mut open: Option<usize> = None;
    for (s, arrow) in segs.into_iter().filter(|(s, _)| bar::width(s) > 0) {
        let tip = arrow.as_ref().map_or(0, |a| a.glyph.width());
        let most = if tight { half.saturating_sub(1) } else { room };
        let s = bar::sized(s, None, Some(most.saturating_sub(tip).max(1)));
        let w = bar::width(&s) + tip;
        let at = open.map(|end| match &arrow {
            Some(_) => end,
            None if half.max(end + APART) + w <= room => half.max(end + APART),
            None => end + APART,
        });
        let at = match (at.filter(|at| at + w <= room), out.last_mut()) {
            (Some(at), Some(line)) => {
                // The arrow before it points onto its ground now.
                if let (Some(a), Some((_, p))) = (&arrow, line.last_mut())
                    && let Style::Arrow(from, _) = p.style
                {
                    p.style = Style::Arrow(from, a.ground);
                }
                open = None;
                at
            }
            _ => {
                out.push(Vec::new());
                open = Some(w);
                0
            }
        };
        let Some(line) = out.last_mut() else { continue };
        let mut x = at;
        let tip = arrow.map(|a| Piece::new(a.glyph, Style::Arrow(a.ground, None)));
        for p in s.into_iter().chain(tip) {
            let w = p.text.width();
            line.push((look.text_x() + x as u16, p));
            x += w;
        }
    }
    out
}

/// A group's members as lines of `room` cells at most, as many to a line as
/// fit, `sep` between two on one.
pub fn gather(segs: Vec<Segment>, sep: Option<&Piece>, room: usize) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    let between = sep.map_or(Piece::new(" ", Style::Normal), Piece::clone);
    for s in segs.into_iter().filter(|s| bar::width(s) > 0) {
        let s = bar::sized(s, None, Some(room.max(1)));
        match out.last_mut() {
            Some(l) if bar::width(l) + between.text.width() + bar::width(&s) <= room => {
                l.push(between.clone());
                l.extend(s);
            }
            _ => out.push(s),
        }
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

/// What stands on a rail: one thing under another, each `Look::content`
/// wide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailBody {
    /// A row filled edge to edge, or a list's.
    Rows(Vec<Row>),
    /// A module: its head (an icon, its name) over its values, a row each.
    Item {
        head: Option<Piece>,
        values: Vec<Piece>,
        tab: Option<Box<Tab>>,
    },
    Rule(Style),
}

/// A module on its own ground on a rail: a tab against the screen's edge. A
/// cap is half a cell across, and half a row is a whole one, so its corners
/// are cut on the side facing the panes, in the gutter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    /// The gutter beside its first row, those between, and the last.
    pub edge: [Option<Piece>; 3],
    /// Beside the only row of one that has one.
    pub only: Option<Piece>,
    /// It abuts its neighbours: `join = "arrows"`.
    pub abuts: bool,
}

impl Tab {
    fn beside(&self, row: usize, rows: usize) -> Option<&Piece> {
        match row {
            _ if rows == 1 => self.only.as_ref(),
            0 => self.edge[0].as_ref(),
            r if r + 1 == rows => self.edge[2].as_ref(),
            _ => self.edge[1].as_ref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RailBlock {
    pub body: RailBody,
    pub priority: Option<u8>,
    /// It goes before anything is hidden behind the last row (the session).
    pub spare: bool,
}

impl RailBlock {
    fn rows(&self) -> usize {
        match &self.body {
            RailBody::Rows(r) => r.len(),
            RailBody::Item { head, values, .. } => usize::from(head.is_some()) + values.len(),
            RailBody::Rule(_) => 1,
        }
    }
    fn is_list(&self) -> bool {
        matches!(self.body, RailBody::Rows(_))
    }
    fn tab(&self) -> Option<&Tab> {
        match &self.body {
            RailBody::Item { tab, .. } => tab.as_deref(),
            _ => None,
        }
    }
}

/// A blank row stands between two blocks, unless both are rows of a list or
/// pills that abut.
fn airy(a: &RailBlock, b: &RailBlock) -> bool {
    let abut = |x: &RailBlock| x.tab().is_some_and(|t| t.abuts);
    !(a.is_list() && b.is_list() || abut(a) && abut(b))
}

fn airs(s: &[RailBlock]) -> usize {
    s.windows(2).filter(|w| airy(&w[0], &w[1])).count()
}

/// Place a rail's three sections, as [`lay_out`] does a sidebar's. As rows
/// run out, in order: the blank rows from the top down, what stands under a
/// value with no head (the date under the clock), modules' second values by
/// priority, modules by priority, the others' head and value onto one row,
/// the spare rows, and then `more` stands for what is left of the last
/// section, whose last block stays. Pills need the blank rows to be told
/// apart: with those, they go after the modules with a priority.
pub fn lay_out_rail(
    mut sections: [Vec<RailBlock>; 3],
    look: &Look,
    more: &Piece,
) -> Vec<(u16, u16, Piece)> {
    let rows = look.rows as usize;
    let room = look.content();
    if rows == 0 || room == 0 {
        return Vec::new();
    }
    for s in &mut sections {
        s.retain(|b| b.rows() > 0);
        tidy_rules(s);
    }
    let mut more_row = false;
    let mut apart = sections
        .iter()
        .flatten()
        .any(|b| b.tab().is_some_and(|t| !t.abuts));
    let mut air;
    loop {
        // The centre keeps a row for a message's mark.
        let used = sections[0].iter().map(RailBlock::rows).sum::<usize>()
            + sections[1]
                .iter()
                .map(RailBlock::rows)
                .sum::<usize>()
                .max(1)
            + sections[2].iter().map(RailBlock::rows).sum::<usize>()
            + usize::from(more_row);
        air = sections.iter().map(|s| airs(s)).sum::<usize>();
        if used + if apart { air } else { 0 } <= rows {
            air = air.min(rows - used);
            break;
        }
        if !give_a_row(&mut sections, &mut more_row, &mut apart, room) {
            air = 0;
            break;
        }
    }
    if more_row {
        sections[2].push(RailBlock {
            body: RailBody::Rows(vec![Row {
                pieces: vec![centred(more, room)],
                short: more.clone(),
                filled: false,
                folds: false,
            }]),
            priority: None,
            spare: false,
        });
    }
    let mut skip = sections.iter().map(|s| airs(s)).sum::<usize>() - air;
    let built = sections.map(|s| {
        let mut out: Vec<Line> = Vec::new();
        for (i, b) in s.iter().enumerate() {
            if i > 0 && airy(&s[i - 1], b) {
                if skip > 0 {
                    skip -= 1;
                } else {
                    out.push(Vec::new());
                }
            }
            match &b.body {
                RailBody::Rows(r) => out.extend(r.iter().map(|r| full_row(r, look))),
                RailBody::Item { head, values, tab } => {
                    let n = b.rows();
                    out.extend(head.iter().chain(values).enumerate().map(|(i, p)| {
                        let mut line = vec![(look.mark(), centred(p, room))];
                        if let Some(e) = tab.as_ref().and_then(|t| t.beside(i, n)) {
                            line.push((look.gutter(), e.clone()));
                        }
                        line
                    }));
                }
                RailBody::Rule(st) => {
                    out.push(vec![(look.mark(), Piece::new("─".repeat(room), *st))])
                }
            }
        }
        out
    });
    let [top, middle, bottom] = built;
    let bottom_at = rows.saturating_sub(bottom.len());
    let free = bottom_at.saturating_sub(top.len());
    let mid_at = top.len() + free.saturating_sub(middle.len()) / 2;
    [(0, top), (mid_at, middle), (bottom_at, bottom)]
        .into_iter()
        .flat_map(|(at, lines)| {
            lines
                .into_iter()
                .enumerate()
                .map(move |(i, l)| (at + i, l))
                .filter(|(y, _)| *y < rows)
                .flat_map(|(y, l)| l.into_iter().map(move |(x, p)| (x, y as u16, p)))
        })
        .collect()
}

/// Rules only between two blocks that show, one at a time.
fn tidy_rules(s: &mut Vec<RailBlock>) {
    let rule = |b: &RailBlock| matches!(b.body, RailBody::Rule(_));
    s.dedup_by(|b, a| rule(a) && rule(b));
    if s.first().is_some_and(rule) {
        s.remove(0);
    }
    if s.last().is_some_and(rule) {
        s.pop();
    }
}

/// The next thing to give a rail a row or more back; false with nothing left.
fn give_a_row(
    sections: &mut [Vec<RailBlock>; 3],
    more: &mut bool,
    apart: &mut bool,
    room: usize,
) -> bool {
    // Lowest first; what has no priority goes last.
    let rank = |p: Option<u8>| p.map_or(u16::MAX, u16::from);
    let find = |sections: &[Vec<RailBlock>; 3], f: &dyn Fn(&RailBlock) -> bool| {
        sections
            .iter()
            .enumerate()
            .flat_map(|(i, s)| s.iter().enumerate().map(move |(k, b)| (i, k, b)))
            .filter(|(_, _, b)| f(b))
            .min_by_key(|(i, k, b)| (rank(b.priority), *i, *k))
            .map(|(i, k, _)| (i, k))
    };
    let second = |headed: bool| {
        move |b: &RailBlock| {
            matches!(&b.body, RailBody::Item { head, values, .. }
                if head.is_some() == headed && values.len() > 1)
        }
    };
    let extra = find(sections, &second(false)).or_else(|| find(sections, &second(true)));
    if let Some((i, k)) = extra {
        if let RailBody::Item { values, .. } = &mut sections[i][k].body {
            values.pop();
        }
        return true;
    }
    if let Some((i, k)) = find(sections, &|b| b.priority.is_some()) {
        sections[i].remove(k);
        tidy_rules(&mut sections[i]);
        return true;
    }
    if std::mem::take(apart) {
        return true;
    }
    let two = |b: &RailBlock| matches!(&b.body, RailBody::Item { head: Some(_), values, .. } if !values.is_empty());
    if let Some((i, k)) = find(sections, &two) {
        if let RailBody::Item { head, values, .. } = &mut sections[i][k].body
            && let Some(h) = head.take()
        {
            let h = clip(
                h.text.trim(),
                1 + h
                    .text
                    .trim()
                    .chars()
                    .next()
                    .map_or(0, |c| c.width().unwrap_or(1).saturating_sub(1)),
            );
            let v = &mut values[0];
            v.text = format!("{h}{}", shorten(&v.text, room.saturating_sub(h.width())));
        }
        return true;
    }
    let mut folded = false;
    for b in sections.iter_mut().flatten() {
        if let RailBody::Rows(r) = &mut b.body {
            let had = r.len();
            r.retain(|r| !r.folds);
            folded |= r.len() < had;
        }
    }
    if folded {
        return true;
    }
    if let Some((i, k)) = find(sections, &|b| b.spare) {
        sections[i].remove(k);
        return true;
    }
    if sections[2].len() > 1 {
        sections[2].remove(0);
        *more = true;
        return true;
    }
    false
}

/// A piece across the whole rail, its text in the middle: the row is the
/// target, not the two characters on it.
fn centred(p: &Piece, room: usize) -> Piece {
    let text = shorten(p.text.trim(), room);
    let w = text.width();
    let left = room.saturating_sub(w) / 2;
    Piece {
        text: format!(
            "{}{text}{}",
            " ".repeat(left),
            " ".repeat(room.saturating_sub(w + left))
        ),
        ..p.clone()
    }
}

/// A value held to `w` cells, losing in turn its fraction (`24.1G` is
/// `24G`), a leading arrow, the percent sign, and then its end.
pub fn shorten(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    let mut out = s.to_string();
    if let Some(dot) = out.find('.') {
        let after = out[dot + 1..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(out.len(), |i| dot + 1 + i);
        let number = dot > 0 && out.as_bytes()[dot - 1].is_ascii_digit() && after > dot + 1;
        if number {
            out.replace_range(dot..after, "");
        }
    }
    let numeric = out.contains(|c: char| c.is_ascii_digit());
    if out.width() > w
        && numeric
        && let Some(c) = out.chars().next().filter(|c| !c.is_alphanumeric())
    {
        out = out[c.len_utf8()..].to_string();
    }
    if out.width() > w
        && numeric
        && let Some(n) = out.strip_suffix('%')
    {
        out = n.to_string();
    }
    if out.width() <= w {
        out
    } else if w == 0 {
        String::new()
    } else {
        format!("{}…", clip(&out, w - 1))
    }
}

/// A bar module's text as a rail's rows, for a module that says nothing of
/// its own: its head, when the text carries an icon, and its values. Its
/// name is dropped from the front (the head says it), a lone sign is glued
/// to what follows it (`↓ 1.2M`), words share a row while they fit, and a
/// time comes first, whatever the rest is cut to.
pub fn split(name: &str, text: &str, room: usize) -> (Option<String>, Vec<String>) {
    let mut words: Vec<String> = Vec::new();
    let mut glue = String::new();
    for w in text.split_whitespace() {
        let sign = w.width() <= 1 && !w.chars().all(char::is_alphanumeric);
        if sign && !is_icon(w) {
            glue.push_str(w);
            continue;
        }
        words.push(format!("{}{w}", std::mem::take(&mut glue)));
    }
    if !glue.is_empty() {
        words.push(glue);
    }
    let head = words
        .first()
        .filter(|w| words.len() > 1 && is_icon(w))
        .cloned();
    if head.is_some() {
        words.remove(0);
    }
    if words.len() > 1 && words[0].trim_end_matches(':').eq_ignore_ascii_case(name) {
        words.remove(0);
    }
    if let Some(i) = words.iter().position(|w| is_time(w)) {
        let t = words.remove(i);
        words.insert(0, t);
    }
    let mut rows: Vec<String> = Vec::new();
    for w in words {
        match rows.last_mut() {
            Some(r) if !is_time(r) && r.width() + 1 + w.width() <= room => {
                r.push(' ');
                r.push_str(&w);
            }
            _ => rows.push(w),
        }
    }
    rows.truncate(MOST_VALUES);
    (head, rows)
}

/// Rows a module's values take at most when it does not lay them out itself.
const MOST_VALUES: usize = 3;

/// One glyph of a font's private area: a Nerd Font's icon.
fn is_icon(s: &str) -> bool {
    let mut c = s.chars();
    matches!(
        (c.next(), c.next()),
        (Some('\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{10ffff}'), None)
    )
}

/// `10:45`, `10:45:07`.
pub fn is_time(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    (2..=3).contains(&parts.len())
        && parts
            .iter()
            .all(|p| (1..=2).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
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
            body: Body::Text(vec![Piece::new(s, Style::Normal)], None),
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
                folds: false,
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
        let members = ["cpu 12%", "mem 9G", "swap 100%"]
            .map(|s| vec![Piece::new(s, Style::Normal)])
            .to_vec();
        let sep = Piece::new(" | ", Style::Dim);
        let lines = gather(members, Some(&sep), 22);
        let group = Block {
            body: Body::Lines(lines.into_iter().map(|l| (l, None)).collect()),
            priority: None,
        };
        let g = drawn(
            [vec![text("x"), group, text("y")], vec![], vec![]],
            &look(6),
        );
        assert_eq!(&g[..4], [" x", " cpu 12% | mem 9G", " swap 100%", " y"]);
    }

    /// Each line a short powerline bar: an arrow between two in their
    /// grounds, the last onto the bar's.
    #[test]
    fn pills_joined_by_arrows_abut_on_their_line() {
        let pill = |s: &str, n: u8| Block {
            body: Body::Text(
                vec![Piece::new(format!(" {s} "), Style::Normal)],
                Some(Arrow {
                    glyph: ">".into(),
                    ground: Some(Color::Indexed(n)),
                }),
            ),
            priority: None,
        };
        let s = || {
            [
                vec![pill("disk", 1), pill("main", 2), pill("cpu 12%", 3)],
                vec![],
                vec![],
            ]
        };
        let g = drawn(s(), &look(6));
        assert_eq!(&g[..2], ["  disk > main >", "  cpu 12% >"]);
        let (a, b) = (Some(Color::Indexed(1)), Some(Color::Indexed(2)));
        let arrows: Vec<Style> = lay_out(s(), &look(6))
            .into_iter()
            .filter(|(_, y, p)| *y == 0 && p.text == ">")
            .map(|(_, _, p)| p.style)
            .collect();
        assert_eq!(arrows, [Style::Arrow(a, b), Style::Arrow(b, None)]);
    }

    #[test]
    fn rows_off_the_path_fold_before_names_go() {
        let mut list = rows(&["zsh", "pc", "far"]);
        if let Body::Rows(r) = &mut list.body {
            r[2].folds = true;
        }
        let g = drawn([vec![list], vec![], vec![text("a b"), text("c")]], &look(3));
        assert_eq!(g, [" 1 zsh", " 2 pc", " a b        c"]);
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

    fn item(head: &str, values: &[&str], priority: Option<u8>) -> RailBlock {
        let dim = |s: &str| Piece::new(s, Style::Dim);
        RailBlock {
            body: RailBody::Item {
                head: (!head.is_empty()).then(|| dim(head)),
                values: values
                    .iter()
                    .map(|v| Piece::new(*v, Style::Normal))
                    .collect(),
                tab: None,
            },
            priority,
            spare: false,
        }
    }
    fn list(names: &[&str], spare: bool) -> RailBlock {
        let Body::Rows(mut r) = rows(names).body else {
            unreachable!()
        };
        for (r, n) in r.iter_mut().zip(names) {
            r.pieces[0].text = n.to_string();
        }
        RailBlock {
            body: RailBody::Rows(r),
            priority: None,
            spare,
        }
    }
    /// The handoff's board 5c: git 30, net 20, disk 10, the rest none.
    fn rail(rows: u16) -> Vec<String> {
        let look = Look {
            width: 6,
            ..look(rows)
        };
        let sections = [
            vec![
                list(&["work"], true),
                list(&[" 1", " 2", "!3", " 4"], false),
            ],
            vec![],
            vec![
                item("net", &["↓1.2M", "↑40K"], Some(20)),
                item("disk", &["61%"], Some(10)),
                item("git", &["main", "+2"], Some(30)),
                item("C", &["12%"], None),
                item("M", &["24.1G"], None),
                item("", &["10:45", "Mo 14"], None),
            ],
        ];
        let mut grid = vec![vec![' '; 6]; rows as usize];
        for (x, y, p) in lay_out_rail(sections, &look, &Piece::new("⋯", Style::Dim)) {
            for (i, c) in p.text.chars().enumerate() {
                grid[y as usize][x as usize + i] = c;
            }
        }
        grid.iter()
            .map(|r| r.iter().collect::<String>().trim_end().to_string())
            .collect()
    }

    #[test]
    fn a_rail_stacks_heads_over_values() {
        let g = rail(35);
        assert_eq!(&g[..6], ["work", " 1", " 2", "!3", " 4", ""]);
        assert_eq!(
            &g[16..],
            [
                " net", "↓1.2M", "↑40K", "", "disk", " 61%", "", " git", "main", " +2", "", "  C",
                " 12%", "", "  M", "24.1G", "", "10:45", "Mo 14"
            ]
        );
    }

    /// The order of the handoff's board 5c.
    #[test]
    fn what_a_rail_gives_up_as_rows_run_out() {
        let has = |g: &[String], s: &str| g.iter().any(|l| l.contains(s));
        // 24: one blank row of the five is lost, the first.
        let g = rail(24);
        assert_eq!(&g[6..10], [" net", "↓1.2M", "↑40K", "disk"], "{g:?}");
        assert!(has(&g, "Mo 14"));
        // 18: the blanks, the date, net's second value (20 over disk's 10,
        // which has none).
        let g = rail(18);
        assert!(!has(&g, "Mo 14") && !has(&g, "↑40K"), "{g:?}");
        assert!(has(&g, "+2") && has(&g, "disk"), "{g:?}");
        // 15: git's second value, then disk.
        let g = rail(15);
        assert!(!has(&g, "+2") && !has(&g, "disk"), "{g:?}");
        assert!(has(&g, "net"), "{g:?}");
        // 12: net, then git.
        let g = rail(12);
        assert!(!has(&g, "net") && !has(&g, "git"), "{g:?}");
        // 10: head and value on one row.
        let g = rail(10);
        assert!(has(&g, "C12%") && has(&g, "10:45"), "{g:?}");
        // Workspaces and the last block stay, the rest behind the mark.
        let g = rail(7);
        assert!(!has(&g, "work") && has(&g, "!3"), "{g:?}");
        assert_eq!(&g[5..], ["10:45", "  ⋯"], "{g:?}");
        assert!(rail(0).is_empty());
    }

    fn tabbed(abuts: bool, rows: u16) -> Vec<String> {
        let p = |s: &str| Some(Piece::new(s, Style::Cap));
        let tab = |mut b: RailBlock| {
            if let RailBody::Item { tab, .. } = &mut b.body {
                *tab = Some(Box::new(Tab {
                    edge: [p("a"), p("b"), p("c")],
                    only: p(")"),
                    abuts,
                }));
            }
            b
        };
        let look = Look {
            width: 6,
            ..look(rows)
        };
        let s = [
            vec![],
            vec![],
            vec![
                tab(item("net", &["1M", "2M"], None)),
                tab(item("git", &["main"], Some(3))),
                tab(item("", &["10:45"], None)),
            ],
        ];
        let mut grid = vec![vec![' '; 6]; rows as usize];
        for (x, y, p) in lay_out_rail(s, &look, &Piece::new("⋯", Style::Dim)) {
            for (i, c) in p.text.chars().enumerate() {
                grid[y as usize][x as usize + i] = c;
            }
        }
        grid.iter().map(|r| r.iter().collect()).collect()
    }

    /// A pill on a rail is a tab, its edge in the gutter; its blank rows
    /// outlast modules with a priority. Joined by arrows they abut.
    #[test]
    fn a_rails_pills_are_tabs() {
        assert_eq!(
            tabbed(false, 9),
            [
                "      ", " net a", " 1M  b", " 2M  c", "      ", " git a", "main c", "      ",
                "10:45)"
            ]
        );
        assert_eq!(
            tabbed(false, 5)[1..],
            [" net a", " 1M  c", "      ", "10:45)"]
        );
        assert_eq!(
            tabbed(true, 7)[1..],
            [" net a", " 1M  b", " 2M  c", " git a", "main c", "10:45)"]
        );
    }

    #[test]
    fn a_value_is_shortened_in_order() {
        for (s, w, want) in [
            ("24.1G", 5, "24.1G"),
            ("24.1G", 4, "24G"),
            ("↓1.2M", 3, "↓1M"),
            ("↓12.2M", 3, "12M"),
            ("100%", 3, "100"),
            ("deploy", 5, "depl…"),
            ("v1.x", 3, "v1…"),
            ("10", 0, ""),
        ] {
            assert_eq!(shorten(s, w), want, "{s} in {w}");
        }
    }

    #[test]
    fn a_text_that_says_nothing_of_rails_is_split_for_one() {
        let rows = |n: &str, s: &str| split(n, s, 5).1;
        assert_eq!(rows("net", "↓ 1.2M  ↑ 40K"), ["↓1.2M", "↑40K"]);
        assert_eq!(rows("disk", "disk 61%"), ["61%"]);
        assert_eq!(rows("git", "main +2"), ["main", "+2"]);
        assert_eq!(
            rows("datetime", "Mon 14 Dec  10:45"),
            ["10:45", "Mon", "14"]
        );
        assert_eq!(rows("x", "a b c"), ["a b c"]);
        assert_eq!(rows("x", "x"), ["x"], "a text that is only its name");
        assert!(rows("x", "  ").is_empty());
        let (head, rows) = split("cpu", "\u{f035b} 12%", 5);
        assert_eq!(
            (head.as_deref(), rows),
            (Some("\u{f035b}"), vec!["12%".into()])
        );
        assert!(is_time("9:05") && is_time("10:45:07"));
        assert!(!is_time("10:") && !is_time("a:b") && !is_time("10"));
    }
}
