//! Screens for plugins, their tooltips and their badges (DESIGN.md, "Plugins:
//! Neovim's shape, in Lua"; the design is `doc/handoffs/done/PLUGIN_PANEL.md` and
//! its script `PLUGIN_PANEL_screen.js`, rendered in `PLUGIN_PANEL_MOCK.txt`).
//!
//! A plugin describes a screen in blocks (headings, rows, text, facts,
//! progress, logs) and never places a cell. This draws them, in the settings
//! panel's frame and with its pieces, into the same grid of theme roles
//! `crate::settings` uses. A port of the handoff's script, function by
//! function, tested cell for cell against its rendering.

use crate::layout::Rect;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::lineedit::{Edit, LineEdit};
use crate::settings::{Grid, Lines, Paint, St, bst_bg, len, panel_width, st, trunc};
use crate::theme::{BorderStyle, Color};

// ---- roles -----------------------------------------------------------------------

/// The four roles a plugin may name for a value, a mark, a badge or a line of
/// text. Nothing else about colour is open to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    #[default]
    Normal,
    Dim,
    Accent,
    Urgent,
}

impl Role {
    pub fn parse(s: &str) -> Option<Role> {
        Some(match s {
            "normal" => Role::Normal,
            "dim" => Role::Dim,
            "accent" => Role::Accent,
            "urgent" => Role::Urgent,
            _ => return None,
        })
    }

    fn theme(self) -> &'static str {
        match self {
            Role::Normal => "toast_fg",
            Role::Dim => "bar_dim",
            Role::Accent => "bar_accent",
            Role::Urgent => "bar_urgent",
        }
    }

    /// How calm it is, for which badge gives way first.
    pub(crate) fn calm(self) -> u8 {
        match self {
            Role::Dim => 0,
            Role::Normal => 1,
            Role::Accent => 2,
            Role::Urgent => 3,
        }
    }
}

fn role_st(role: Role, sel: bool, strong: bool) -> St {
    if sel {
        return if role == Role::Dim {
            st("picker_selected_fg").fade(0.4)
        } else {
            let mut s = st("picker_selected_fg");
            s.b = role != Role::Normal || strong;
            s
        };
    }
    let mut s = st(role.theme());
    s.b = role == Role::Urgent || strong;
    s
}

// ---- blocks ----------------------------------------------------------------------

/// A row's value, in one of the settings panel's shapes or as plain text.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String, Role),
    Choice(String),
    Toggle(bool),
    Slider {
        frac: f64,
        t: String,
    },
    Swatch(Color, String),
    Field(String),
    /// A task's progress, read-only: what it is doing (`fetch`), then how far
    /// (`frac`), or with no fraction how long so far (`time`, `0:04`).
    Meter {
        frac: Option<f64>,
        t: String,
        time: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogStyle {
    #[default]
    Plain,
    /// A match: bold, underlined.
    Hit,
    /// A line number: dim.
    Num,
    Strong,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Fact {
    pub label: String,
    pub value: String,
    pub role: Role,
    pub strong: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub mark: Option<(String, Role)>,
    pub note: Option<String>,
    pub value: Option<Value>,
    pub select: bool,
    pub keys: Vec<(String, String)>,
    /// Paired keys: a row key and its all-rows form (`u` and `U`), drawn
    /// once as `u/U update`.
    pub alts: Vec<(String, String)>,
    /// The options group `o` opens while this row is selected (a plugin
    /// manager's row is another plugin).
    pub group: Option<String>,
    pub detail: Vec<Block>,
}

impl Row {
    pub fn new(id: &str, name: &str) -> Row {
        Row {
            id: id.into(),
            name: name.into(),
            mark: None,
            note: None,
            value: None,
            select: true,
            keys: Vec::new(),
            alts: Vec::new(),
            group: None,
            detail: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading {
        text: String,
        tag: Option<String>,
        count: Option<String>,
        /// A heading that can be selected, as a row can: its id, its keys and
        /// its detail (its `name` is the heading's text). `None`: a title only.
        row: Option<Box<Row>>,
        /// A heading that folds (`enter`): `Some(true)` starts folded. Needs
        /// `row`, since the fold is remembered by its id.
        fold: Option<bool>,
    },
    Row(Row),
    Text {
        t: String,
        role: Role,
        strong: bool,
        max: usize,
    },
    Facts(Vec<Fact>),
    Progress {
        label: String,
        frac: f64,
        num: String,
    },
    Log {
        lines: Vec<Vec<(String, LogStyle)>>,
        n: Option<usize>,
        at: Option<usize>,
    },
    Sep,
    Space,
}

/// A paragraph's lines: `max` at most, the last ending in `…` when cut, each
/// cut to the width.
fn wrap(text: &str, w: i32, max: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for wd in text.split(' ') {
        if cur.is_empty() {
            cur = wd.to_string();
        } else if len(&cur) + 1 + len(wd) <= w {
            cur.push(' ');
            cur.push_str(wd);
        } else {
            lines.push(std::mem::take(&mut cur));
            cur = wd.to_string();
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max {
        lines.truncate(max);
        let last = lines.pop().unwrap_or_default();
        lines.push(trunc(&format!("{last} …"), w));
        return lines;
    }
    lines.into_iter().map(|l| trunc(&l, w)).collect()
}

/// The middle of a long string gives way: a link keeps its host and its end.
pub fn trunc_mid(s: &str, n: i32) -> String {
    let a: Vec<char> = s.chars().collect();
    if a.len() as i32 <= n {
        return s.to_string();
    }
    if n <= 1 {
        return if n == 1 { "…".into() } else { String::new() };
    }
    let head = ((n - 1) as usize).div_ceil(2);
    let tail = n as usize - 1 - head;
    let mut out: String = a[..head].iter().collect();
    out.push('…');
    out.extend(&a[a.len() - tail..]);
    out
}

fn value_segs(v: &Option<Value>, cw: i32, sel: bool) -> Vec<(String, St)> {
    let mut segs: Vec<(String, St)> = Vec::new();
    let Some(v) = v else {
        return segs;
    };
    let mut p = |t: &str, s: St| segs.push((t.to_string(), s));
    let compact = cw < 28;
    let sp = if compact { "" } else { " " };
    let base = if sel {
        st("picker_selected_fg")
    } else {
        st("toast_fg")
    };
    let dim = if sel {
        st("picker_selected_fg").fade(0.4)
    } else {
        st("bar_dim")
    };
    let acc = if sel {
        st("picker_selected_fg").bold()
    } else {
        st("bar_accent")
    };
    match v {
        Value::Text(t, role) => p(t, role_st(*role, sel, false)),
        Value::Choice(c) => {
            p(&format!("‹{sp}"), acc);
            p(c, base);
            p(&format!("{sp}›"), acc);
        }
        Value::Toggle(on) => {
            p(&format!("[{sp}"), dim);
            p(
                if *on { "on" } else { "off" },
                if *on { acc.bold() } else { base },
            );
            p(&format!("{sp}]"), dim);
        }
        Value::Slider { frac, t } => {
            let sw = if cw >= 60 {
                17
            } else if cw >= 40 {
                7
            } else if cw >= 34 {
                5
            } else {
                0
            };
            if sw > 0 {
                let k = (frac * (sw - 1) as f64).round() as i32;
                for i in 0..sw {
                    if i < k {
                        p(
                            "━",
                            if sel {
                                st("picker_selected_fg")
                            } else {
                                st("bar_accent")
                            },
                        );
                    } else if i == k {
                        p(
                            "●",
                            if sel {
                                st("picker_selected_fg").bold()
                            } else {
                                st("toast_fg").bold()
                            },
                        );
                    } else {
                        p("─", dim);
                    }
                }
                p(" ", base);
            }
            if !compact && len(t) < 4 {
                p(&" ".repeat((4 - len(t)) as usize), base);
            }
            p(&format!("‹{sp}"), acc);
            p(t, base);
            p(&format!("{sp}›"), acc);
        }
        Value::Swatch(c, hex) => {
            p(&format!("[{sp}"), dim);
            p(
                "██",
                St {
                    fg: Some(Paint::Lit(*c)),
                    ..St::default()
                },
            );
            p(&format!(" {hex}"), base);
            p(&format!("{sp}]"), dim);
        }
        Value::Field(text) => {
            let max_in = (cw - if cw >= 60 { 44 } else { 22 }).max(4);
            p(&format!("[{sp}"), dim);
            p(&trunc(&format!("\"{text}\""), max_in), base);
            p(&format!("{sp}]"), dim);
        }
        Value::Meter { frac, t, time } => {
            // The slider without arrows: nothing here steps.
            let mw = match frac {
                None => 0,
                Some(_) if cw >= 60 => 13,
                Some(_) if cw >= 40 => 7,
                Some(_) if cw >= 34 => 5,
                Some(_) => 0,
            };
            p(
                t,
                if sel {
                    st("picker_selected_fg").bold()
                } else {
                    st("bar_accent")
                },
            );
            if frac.is_none()
                && let Some(time) = time
            {
                p(&format!(" {time}"), base);
            }
            if let Some(f) = frac
                && mw > 0
            {
                p(" ", base);
                let k = (f * (mw - 1) as f64).round() as i32;
                for i in 0..mw {
                    if i < k {
                        p(
                            "━",
                            if sel {
                                st("picker_selected_fg")
                            } else {
                                st("bar_accent")
                            },
                        );
                    } else if i == k {
                        p(
                            "●",
                            if sel {
                                st("picker_selected_fg").bold()
                            } else {
                                st("toast_fg").bold()
                            },
                        );
                    } else {
                        p("─", dim);
                    }
                }
                if cw >= 60 {
                    p(&format!(" {:>3}%", (f * 100.0).round() as i32), base);
                }
            }
        }
    }
    segs
}

fn draw_row(s: &mut Grid, x0: i32, y: i32, cw: i32, r: &Row, sel: bool, query: &str) {
    let wide = cw >= 60;
    let base = if sel {
        st("picker_selected_fg")
    } else {
        st("toast_fg")
    };
    if sel {
        s.fill(x0 - 1, y, cw + 2, 1, St::default().bg("picker_selected_bg"));
    }
    if r.select {
        s.put(
            x0,
            y,
            if sel { "›" } else { " " },
            if sel {
                st("picker_selected_fg").bold()
            } else {
                st("bar_accent").bold()
            },
        );
    }
    let segs = value_segs(&r.value, cw, sel);
    let vw: i32 = segs.iter().map(|(t, _)| len(t)).sum();
    let vx = x0 + cw - vw;
    let mk_w = r.mark.as_ref().map(|(m, _)| len(m) + 1).unwrap_or(0);
    let show_note = wide && r.note.is_some();
    let room = vx - (x0 + 2) - 2 - mk_w;
    let name_max = if show_note {
        (24 - mk_w).min(room)
    } else {
        room
    }
    .max(1);
    let nm = trunc(&r.name, name_max);
    let q = query.to_lowercase();
    let mi = if q.is_empty() {
        None
    } else {
        r.name
            .to_lowercase()
            .find(&q)
            .map(|b| r.name[..b].chars().count())
    };
    let qn = q.chars().count();
    for (i, ch) in nm.chars().enumerate() {
        let hit = mi.is_some_and(|m| i >= m && i < m + qn) && ch != '…';
        let mut s2 = base;
        s2.u = hit;
        s2.b = hit;
        s.set(x0 + 2 + i as i32, y, ch, s2);
    }
    if let Some((m, role)) = &r.mark {
        s.put(
            x0 + 2 + len(&nm) + 1,
            y,
            m,
            role_st(*role, sel, *role != Role::Normal),
        );
    }
    if let (true, Some(note)) = (show_note, &r.note) {
        let nx = x0 + 28;
        let nmax = vx - 2 - nx;
        if nmax > 3 {
            s.put(
                nx,
                y,
                &trunc(note, nmax),
                if sel {
                    st("picker_selected_fg").fade(0.4)
                } else {
                    st("bar_dim")
                },
            );
        }
    }
    let mut x = vx;
    for (t, st) in segs {
        x = s.put(x, y, &t, st);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_head(s: &mut Grid, x0: i32, y: i32, cw: i32, h: &Head, sel: bool, hch: char) {
    let (strong, dim) = if sel {
        s.fill(x0 - 1, y, cw + 2, 1, St::default().bg("picker_selected_bg"));
        (
            st("picker_selected_fg").bold(),
            st("picker_selected_fg").fade(0.4),
        )
    } else {
        (st("bar_accent").bold(), st("bar_dim"))
    };
    let cnt = h.count.clone().unwrap_or_default();
    let mut x = x0;
    if h.folded {
        x = s.put(x, y, "▸ ", strong);
    }
    let tag_w = h.tag.as_ref().map(|t| len(t) + 1).unwrap_or(0);
    let name_max =
        (cw - (x - x0) - tag_w - if cnt.is_empty() { 0 } else { len(&cnt) + 1 } - 4).max(1);
    x = s.put(x, y, &trunc(&h.text, name_max), strong);
    if let Some(t) = &h.tag {
        let room = cw - (x - x0) - 1 - if cnt.is_empty() { 0 } else { len(&cnt) + 1 } - 2;
        if room > 0 {
            x = s.put(x + 1, y, &trunc(t, room), dim);
        }
    }
    let end = if cnt.is_empty() {
        x0 + cw
    } else {
        x0 + cw - len(&cnt) - 1
    };
    x += 1;
    while x < end {
        s.set(x, y, hch, dim);
        x += 1;
    }
    if !cnt.is_empty() {
        s.put(x0 + cw - len(&cnt), y, &cnt, dim);
    }
}

/// `label value · label value`: pairs go from the end, then the labels go.
fn draw_facts(s: &mut Grid, x: i32, y: i32, w: i32, items: &[Fact]) {
    let w_of = |arr: &[Fact], lab: bool| -> i32 {
        arr.iter()
            .enumerate()
            .map(|(i, it)| {
                (if i > 0 { 3 } else { 0 })
                    + if lab && !it.label.is_empty() {
                        len(&it.label) + 1
                    } else {
                        0
                    }
                    + len(&it.value)
            })
            .sum()
    };
    let mut its: Vec<Fact> = items.to_vec();
    while its.len() > 1 && w_of(&its, true) > w {
        its.pop();
    }
    let lab = w_of(&its, true) <= w;
    let mut cx = x;
    for (i, it) in its.iter().enumerate() {
        if i > 0 {
            cx = s.put(cx, y, " · ", st("bar_dim"));
        }
        if lab && !it.label.is_empty() {
            cx = s.put(cx, y, &format!("{} ", it.label), st("bar_dim"));
        }
        cx = s.put(
            cx,
            y,
            &trunc(&it.value, (x + w - cx).max(1)),
            role_st(it.role, false, it.strong),
        );
    }
}

/// The slider without its arrows: label, bar, number. Under 5 cells the bar goes.
fn draw_progress(s: &mut Grid, x: i32, y: i32, w: i32, label: &str, frac: f64, num: &str) {
    let bw = w
        - len(label)
        - len(num)
        - if label.is_empty() { 0 } else { 1 }
        - if num.is_empty() { 0 } else { 1 };
    let mut cx = x;
    if !label.is_empty() {
        cx = s.put(
            cx,
            y,
            &trunc(label, (w - len(num) - 1).max(1)),
            st("toast_fg"),
        ) + 1;
    }
    if bw >= 5 {
        let k = (frac * (bw - 1) as f64).round() as i32;
        for i in 0..bw {
            if i < k {
                s.set(cx + i, y, '━', st("bar_accent"));
            } else if i == k {
                s.set(cx + i, y, '●', st("toast_fg").bold());
            } else {
                s.set(cx + i, y, '─', st("bar_dim"));
            }
        }
    }
    if !num.is_empty() {
        s.put(x + w - len(num), y, num, st("toast_fg"));
    }
}

/// A log line is cut on the right with no `…`: it is the tail of something longer.
fn draw_log(s: &mut Grid, x: i32, y: i32, w: i32, segs: &[(String, LogStyle)], hot: bool) {
    let base = if hot { st("toast_fg") } else { st("bar_dim") };
    let old = s.clip;
    s.clip = Some((x, y, w.max(0), 1));
    let mut cx = x;
    for (t, style) in segs {
        let mut stl = match style {
            LogStyle::Plain => base,
            LogStyle::Hit => st("toast_fg").bold(),
            LogStyle::Num => st("bar_dim"),
            LogStyle::Strong => st("toast_fg").bold(),
        };
        if *style == LogStyle::Hit {
            stl.u = true;
        }
        cx = s.put(cx, y, t, stl);
    }
    s.clip = old;
}

fn log_window(lines: usize, n: usize, at: Option<usize>) -> (usize, usize) {
    let n = n.min(lines);
    let mut start = lines - n;
    if let Some(at) = at {
        start = (at as i64 - ((n as i64 - 1) / 2)).clamp(0, (lines - n) as i64) as usize;
    }
    (start, n)
}

/// A heading as it is laid out: folded or not, and its id when it can be
/// selected.
#[derive(Debug, Clone)]
struct Head {
    text: String,
    tag: Option<String>,
    count: Option<String>,
    folded: bool,
    id: Option<String>,
}

/// One row of a laid-out screen.
#[derive(Debug, Clone)]
enum Line {
    Head(Head),
    Row(Row),
    Text(String, Role, bool),
    Facts(Vec<Fact>),
    Progress(String, f64, String),
    Log(Vec<(String, LogStyle)>, bool),
    Sep,
    Space,
}

/// Blocks to one-row lines; `ind` is 2 in the list (under the names) and 0
/// in the detail area.
fn layout_blocks(blocks: &[Block], cw: i32, ind: i32) -> Vec<Line> {
    layout_folded(blocks, cw, ind, &|_| false)
}

/// [`layout_blocks`], with `folded` saying which headings to draw folded.
fn layout_folded(blocks: &[Block], cw: i32, ind: i32, folded: &dyn Fn(&str) -> bool) -> Vec<Line> {
    let mut out = Vec::new();
    for b in blocks {
        match b {
            Block::Heading {
                text,
                tag,
                count,
                row,
                fold,
            } => {
                let id = row.as_ref().map(|r| r.id.clone());
                out.push(Line::Head(Head {
                    text: text.clone(),
                    tag: tag.clone(),
                    count: count.clone(),
                    folded: fold.is_some() && id.as_deref().is_some_and(folded),
                    id,
                }))
            }
            Block::Row(r) => out.push(Line::Row(r.clone())),
            Block::Text {
                t,
                role,
                strong,
                max,
            } => {
                for ln in wrap(t, cw - ind, *max) {
                    out.push(Line::Text(ln, *role, *strong));
                }
            }
            Block::Facts(f) => out.push(Line::Facts(f.clone())),
            Block::Progress { label, frac, num } => {
                out.push(Line::Progress(label.clone(), *frac, num.clone()))
            }
            Block::Log { lines, n, at } => {
                let (start, n) = log_window(
                    lines.len(),
                    n.filter(|n| *n > 0).unwrap_or(lines.len()),
                    *at,
                );
                for (j, line) in lines.iter().enumerate().skip(start).take(n) {
                    out.push(Line::Log(line.clone(), *at == Some(j)));
                }
            }
            Block::Sep => out.push(Line::Sep),
            Block::Space => out.push(Line::Space),
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_line(
    s: &mut Grid,
    line: &Line,
    x: i32,
    y: i32,
    cw: i32,
    ind: i32,
    sel: bool,
    query: &str,
    hch: char,
) {
    match line {
        Line::Head(h) => draw_head(s, x, y, cw, h, sel, hch),
        Line::Row(r) => draw_row(s, x, y, cw, r, sel, query),
        Line::Text(t, role, strong) => {
            s.put(x + ind, y, t, role_st(*role, false, *strong));
        }
        Line::Facts(f) => draw_facts(s, x + ind, y, cw - ind, f),
        Line::Progress(label, frac, num) => {
            draw_progress(s, x + ind, y, cw - ind, label, *frac, num)
        }
        Line::Log(segs, hot) => draw_log(s, x + ind, y, cw - ind, segs, *hot),
        Line::Sep => {
            for i in 0..cw - ind {
                s.set(x + ind + i, y, hch, st("border_inactive"));
            }
        }
        Line::Space => {}
    }
}

/// The detail area keeps its facts: logs give up lines first.
fn fit_detail(blocks: &[Block], d: usize, cw: i32) -> Vec<Line> {
    let mut bl: Vec<Block> = blocks.to_vec();
    let mut items = layout_blocks(&bl, cw, 0);
    let mut guard = 200;
    while items.len() > d && guard > 0 {
        guard -= 1;
        let mut big: Option<(usize, usize)> = None;
        for (i, b) in bl.iter().enumerate() {
            if let Block::Log { lines, n, .. } = b {
                let k = n.filter(|n| *n > 0).unwrap_or(lines.len());
                if k > 1 && big.is_none_or(|(_, bk)| k > bk) {
                    big = Some((i, k));
                }
            }
        }
        let Some((i, k)) = big else {
            break;
        };
        if let Block::Log { lines, n, .. } = &mut bl[i] {
            *n = Some(k.min(lines.len()) - 1);
        }
        items = layout_blocks(&bl, cw, 0);
    }
    items.truncate(d);
    items
}

// ---- the screen ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    Off,
    /// ranma filters the rows by name.
    Names,
    /// The plugin answers the query (`on_query`).
    Plugin,
}

/// A question on a screen (`s:ask`): it takes the detail area, and only its
/// keys and esc answer it. Every destructive thing a plugin does should go
/// through one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ask {
    pub blocks: Vec<Block>,
    /// The answers: key, label, and the role the key is drawn in.
    pub keys: Vec<(String, String, Role)>,
    /// A line being typed, in the filter's place: its prefix and its text.
    pub input: Option<(String, LineEdit)>,
}

/// What `s:push` covered: the view `esc` goes back to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Back {
    pub status: Option<(String, Role)>,
    pub subtitle: Option<String>,
    pub count: Option<String>,
    pub filter: Filter,
    pub query: LineEdit,
    pub keys: Vec<(String, String)>,
    pub alts: Vec<(String, String)>,
    pub card: Vec<(String, String, Option<String>)>,
    pub body: Vec<Block>,
    pub sel: Option<String>,
}

/// A plugin's screen: what it describes, and where the user is in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Screen {
    pub title: String,
    pub chip: String,
    pub options: bool,
    /// The options group `o` opens in settings (the plugin's name).
    pub group: Option<String>,
    pub filter: Filter,
    pub status: Option<(String, Role)>,
    pub subtitle: Option<String>,
    pub count: Option<String>,
    /// The detail area's preferred height.
    pub detail: usize,
    /// Keys for the whole screen: (key, label).
    pub keys: Vec<(String, String)>,
    /// Paired screen keys: (key, its all-rows form).
    pub alts: Vec<(String, String)>,
    /// The keys card's rows: key, what it does, and the state it is for.
    pub card: Vec<(String, String, Option<String>)>,
    pub body: Vec<Block>,
    /// What an empty body says.
    pub empty: Option<String>,

    /// The selected row, by id.
    pub sel: Option<String>,
    pub query: LineEdit,
    /// The query is one the user typed (not one the plugin opened the
    /// screen with or set): `esc` clears it before it closes the screen.
    pub typed: bool,
    pub filtering: bool,
    pub help: bool,
    pub peek: bool,
    /// The list's first row, when nothing can be selected.
    pub scroll: std::cell::Cell<usize>,
    /// The detail area's height, fixed while the screen is open (0: not
    /// decided yet).
    pub detail_rows: std::cell::Cell<usize>,
    /// Where each row was drawn last: (screen row, id), for the mouse.
    pub rows_at: std::cell::RefCell<Vec<(u16, String)>>,
    /// The question standing, if one does.
    pub ask: Option<Ask>,
    /// The view `s:push` covered; `esc` goes back to it. One level deep.
    pub back: Option<Box<Back>>,

    /// Folds the user made, by heading id: they win over a heading's own
    /// `fold`, and last as long as the screen (a reload it is kept over
    /// included).
    pub folds: std::collections::HashMap<String, bool>,
    /// A line of status on the rule above the keys (`rule`): its segments,
    /// and the keys named on its right (`rule_keys`). It costs no row.
    pub rule: Option<Vec<(String, Role)>>,
    pub rule_keys: Vec<(String, String)>,
    /// Text in place of the keys (`footer`): a moment's word, such as a
    /// reload's.
    pub footer: Option<String>,
    /// The plugin's own name for the screen (`id`), and whether a reload
    /// keeps it (`keep`): the new Lua takes it over by calling
    /// `ranma.screen` with the same id.
    pub name: Option<String>,
    pub keep: bool,
    /// Kept over a reload, and waiting for the new Lua to take it: keys
    /// wait, and `esc` closes it.
    pub adopting: bool,
}

/// What a key asks of the app.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Stay,
    Close,
    /// Peek in or out.
    Peek,
    /// `o`: the plugin's options in the settings panel.
    Options,
    /// A key the plugin bound: the key, and the selected row's id.
    Key(String, Option<String>),
    /// ←→ on an editable value: the row, and which way.
    Step(String, bool),
    /// enter on a text field: the row.
    Edit(String),
    /// The query changed (a plugin-answered filter).
    Query(String),
    /// An ask was answered (it is gone now): the key, the typed text if it
    /// had a line, and the selected row.
    Ask(String, Option<String>, Option<String>),
    /// `esc` on a pushed view: back to the one under it.
    Pop,
}

impl Screen {
    /// Rows that can be selected, in the order they are shown (filtered and
    /// folded): a heading that can be selected is one.
    fn rows(&self) -> Vec<&Row> {
        self.shown_body()
            .iter()
            .filter_map(|b| match b {
                Block::Row(r) if r.select => self.body_row(&r.id),
                Block::Heading { row: Some(r), .. } => self.body_row(&r.id),
                _ => None,
            })
            .collect()
    }

    fn body_row(&self, id: &str) -> Option<&Row> {
        self.body.iter().find_map(|b| match b {
            Block::Row(r) if r.id == id => Some(r),
            Block::Heading { row: Some(r), .. } if r.id == id => Some(r.as_ref()),
            _ => None,
        })
    }

    /// Whether the heading `id` is folded now. A filter opens every fold,
    /// so what it found is never hidden; clearing it shows them folded again.
    pub fn is_folded(&self, id: &str) -> bool {
        if !self.query.is_empty() {
            return false;
        }
        let own = self.body.iter().find_map(|b| match b {
            Block::Heading {
                row: Some(r),
                fold: Some(f),
                ..
            } if r.id == id => Some(*f),
            _ => None,
        });
        match own {
            Some(f) => self.folds.get(id).copied().unwrap_or(f),
            None => false,
        }
    }

    /// The selected heading's id, when a heading that folds is selected.
    fn selected_fold(&self) -> Option<String> {
        let id = self.selected()?.id.clone();
        self.body
            .iter()
            .any(|b| matches!(b, Block::Heading { row: Some(r), fold: Some(_), .. } if r.id == id))
            .then_some(id)
    }

    /// The body as shown: with `filter = names` and a query, the rows whose
    /// name holds it (and the headings above them); without one, a folded
    /// heading without the rows under it (text, logs and the rest stay: a
    /// note after the last group is not the group's).
    fn shown_body(&self) -> Vec<Block> {
        let filtered = if self.filter != Filter::Names || self.query.is_empty() {
            self.body.clone()
        } else {
            let q = self.query.to_lowercase();
            let mut out: Vec<Block> = Vec::new();
            let mut pending: Option<Block> = None;
            for b in &self.body {
                match b {
                    Block::Heading { .. } => pending = Some(b.clone()),
                    Block::Row(r) if r.name.to_lowercase().contains(&q) => {
                        if let Some(h) = pending.take() {
                            out.push(h);
                        }
                        out.push(b.clone());
                    }
                    _ => {}
                }
            }
            out
        };
        let mut out = Vec::with_capacity(filtered.len());
        let mut hiding = false;
        for b in filtered {
            if let Block::Heading { row, .. } = &b {
                hiding = row.as_ref().is_some_and(|r| self.is_folded(&r.id));
                out.push(b);
            } else if !(hiding && matches!(b, Block::Row(_))) {
                out.push(b);
            }
        }
        out
    }

    /// `enter` on a heading that folds: fold it, or open it. Folding the
    /// group the selection was in leaves the heading selected.
    fn toggle_fold(&mut self, id: &str) {
        let now = self.is_folded(id);
        self.folds.insert(id.to_string(), !now);
        self.sel = Some(id.to_string());
    }

    /// A screen the new Lua describes, taking over this one after a reload:
    /// the plugin's content is the new screen's, and where the user is (the
    /// selection, the scroll, the filter and the folds) is this one's.
    pub fn adopt(&mut self, new: Screen) {
        let keep = std::mem::take(self);
        *self = new;
        self.sel = keep.sel;
        self.scroll = keep.scroll;
        self.detail_rows = keep.detail_rows;
        self.query = keep.query;
        self.typed = keep.typed;
        self.filtering = keep.filtering;
        self.folds = keep.folds;
        self.peek = keep.peek;
        self.adopting = false;
    }

    /// The selected row: the one named by `sel`, or the first that can be.
    pub fn selected(&self) -> Option<&Row> {
        let rows = self.rows();
        rows.iter()
            .find(|r| Some(&r.id) == self.sel.as_ref())
            .or(rows.first())
            .copied()
    }

    /// New content: the selection follows the row's id, and when that row is
    /// gone, goes to the one that took its place (the next, else the
    /// previous).
    pub fn set_body(&mut self, body: Vec<Block>) {
        let before: Vec<String> = self.rows().iter().map(|r| r.id.clone()).collect();
        let at = self
            .sel
            .as_ref()
            .and_then(|s| before.iter().position(|id| id == s));
        self.body = body;
        let now: Vec<String> = self.rows().iter().map(|r| r.id.clone()).collect();
        if let Some(sel) = &self.sel
            && !now.contains(sel)
        {
            self.sel = at.and_then(|i| now.get(i).or(now.last()).cloned());
        }
    }

    fn move_sel(&mut self, down: bool) {
        self.move_by(if down { 1 } else { -1 });
    }

    /// Moves the selection by `by` selectable rows, clamped to the list;
    /// `isize::MIN` and `MAX` are the first and the last. With nothing to
    /// select, the list scrolls instead.
    fn move_by(&mut self, by: isize) {
        let ids: Vec<String> = self.rows().iter().map(|r| r.id.clone()).collect();
        if ids.is_empty() {
            let sc = self.scroll.get() as isize;
            // The draw clamps it to the list, reading it as an i32.
            self.scroll
                .set(sc.saturating_add(by).clamp(0, i32::MAX as isize) as usize);
            return;
        }
        let cur = self
            .selected()
            .and_then(|r| ids.iter().position(|i| *i == r.id))
            .unwrap_or(0) as isize;
        let next = cur.saturating_add(by).clamp(0, ids.len() as isize - 1);
        self.sel = Some(ids[next as usize].clone());
    }

    /// A page: the selectable rows drawn last time, less one kept in view.
    fn page(&self) -> usize {
        match self.rows_at.borrow().len() {
            0 => 10,
            n => n.saturating_sub(1).max(1),
        }
    }

    fn next_group(&mut self, back: bool) {
        let body = self.shown_body();
        let mut firsts: Vec<String> = Vec::new();
        let mut after_head = false;
        for b in &body {
            match b {
                // A heading that can be selected is its group's stop: tab
                // reaches a folded group too.
                Block::Heading { row: Some(r), .. } => {
                    firsts.push(r.id.clone());
                    after_head = false;
                }
                Block::Heading { .. } => after_head = true,
                Block::Row(r) if r.select && after_head => {
                    firsts.push(r.id.clone());
                    after_head = false;
                }
                _ => {}
            }
        }
        if firsts.is_empty() {
            return;
        }
        let ids: Vec<String> = self.rows().iter().map(|r| r.id.clone()).collect();
        let cur = self.selected().map(|r| r.id.clone()).unwrap_or_default();
        let cur_i = ids.iter().position(|i| *i == cur).unwrap_or(0);
        let pos = firsts
            .iter()
            .rposition(|f| ids.iter().position(|i| i == f).unwrap_or(0) <= cur_i)
            .unwrap_or(0);
        let n = firsts.len();
        let to = if back {
            (pos + n - 1) % n
        } else {
            (pos + 1) % n
        };
        self.sel = Some(firsts[to].clone());
    }

    fn binds_space(&self) -> bool {
        self.keys.iter().any(|(k, _)| k == "space")
    }

    /// A key. The screen has the keyboard while it is open.
    pub fn key(&mut self, k: &KeyEvent) -> Outcome {
        if self.help {
            self.help = false;
            return Outcome::Stay;
        }
        let name = key_name(k);
        // Kept over a reload, the plugin's functions are gone until the new
        // Lua takes the screen: keys wait, and esc still closes it.
        if self.adopting {
            return if name == "esc" {
                Outcome::Close
            } else {
                Outcome::Stay
            };
        }
        if self.ask.is_some() {
            return self.ask_key(k, &name);
        }
        if self.filtering {
            match k.code {
                KeyCode::Esc => {
                    self.filtering = false;
                    self.query.clear();
                    self.typed = false;
                    return self.query_changed();
                }
                KeyCode::Enter => self.filtering = false,
                KeyCode::Up => self.move_sel(false),
                KeyCode::Down => self.move_sel(true),
                KeyCode::PageUp => self.move_by(-(self.page() as isize)),
                KeyCode::PageDown => self.move_by(self.page() as isize),
                // Home and End stay the list's, as they were before the
                // filter had a caret: ctrl+a and ctrl+e reach its ends.
                KeyCode::Home => self.move_by(isize::MIN),
                KeyCode::End => self.move_by(isize::MAX),
                _ => {
                    if self.query.key(k) == Some(Edit::Changed) {
                        self.typed = !self.query.is_empty();
                        return self.query_changed();
                    }
                }
            }
            return Outcome::Stay;
        }
        if self.peek {
            return match name.as_str() {
                "space" => {
                    self.peek = false;
                    Outcome::Peek
                }
                "esc" => Outcome::Close,
                "q" if !self.plugin_binds("q") => Outcome::Close,
                _ => self.plugin_key(&name),
            };
        }
        match name.as_str() {
            "up" | "k" => self.move_sel(false),
            "down" | "j" => self.move_sel(true),
            "pageup" => self.move_by(-(self.page() as isize)),
            "pagedown" => self.move_by(self.page() as isize),
            "home" => self.move_by(isize::MIN),
            "end" => self.move_by(isize::MAX),
            "tab" => self.next_group(false),
            "backtab" => self.next_group(true),
            "?" => self.help = true,
            // `q` is `esc`, as in settings, unless the plugin binds it: a
            // plugin's own `q` keeps working, so none is broken by this.
            "esc" | "q" if self.back.is_some() && (name == "esc" || !self.plugin_binds("q")) => {
                self.pop();
                return Outcome::Pop;
            }
            // A filter the user typed and kept with enter is cleared before
            // the screen closes; one the plugin opened it with is not.
            "esc" if self.typed && !self.query.is_empty() => {
                self.query.clear();
                self.typed = false;
                return self.query_changed();
            }
            "esc" => return Outcome::Close,
            "q" if !self.plugin_binds("q") => return Outcome::Close,
            "/" if self.filter != Filter::Off => self.filtering = true,
            "left" | "h" | "right" | "l" => {
                if let Some(r) = self.selected()
                    && matches!(
                        r.value,
                        Some(Value::Choice(_) | Value::Toggle(_) | Value::Slider { .. })
                    )
                {
                    return Outcome::Step(r.id.clone(), matches!(name.as_str(), "right" | "l"));
                }
                return self.plugin_key(&name);
            }
            "enter" => {
                if let Some(id) = self.selected_fold() {
                    // A filter has every fold open: there is nothing to fold.
                    if self.query.is_empty() {
                        self.toggle_fold(&id);
                    }
                    return Outcome::Stay;
                }
                if let Some(r) = self.selected()
                    && matches!(r.value, Some(Value::Field(_)))
                {
                    return Outcome::Edit(r.id.clone());
                }
                return self.plugin_key(&name);
            }
            "space" if !self.binds_space() && self.selected().is_some() => {
                self.peek = true;
                return Outcome::Peek;
            }
            "o" if (self.options || self.selected().is_some_and(|r| r.group.is_some()))
                && !self.keys.iter().any(|(k, _)| k == "o") =>
            {
                return Outcome::Options;
            }
            _ => return self.plugin_key(&name),
        }
        Outcome::Stay
    }

    /// While an ask stands: only its keys and esc, and, with a line, typing.
    fn ask_key(&mut self, k: &KeyEvent, name: &str) -> Outcome {
        let row = self.selected().map(|r| r.id.clone());
        let ask = self.ask.as_mut().expect("checked");
        if let Some((_, text)) = ask.input.as_mut() {
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            let alt = k.modifiers.contains(KeyModifiers::ALT);
            let mods = ctrl || alt || k.modifiers.contains(KeyModifiers::SHIFT);
            match k.code {
                KeyCode::Enter | KeyCode::Esc => {
                    let ask = self.ask.take().expect("checked");
                    let text = ask.input.map(|(_, t)| t.into_string());
                    return Outcome::Ask(name.to_string(), text, row);
                }
                // What the line took before it had a caret stays the
                // line's: typing, Backspace and ctrl+u.
                KeyCode::Char(_) if !ctrl && !alt => {
                    text.key(k);
                }
                KeyCode::Backspace if !mods => {
                    text.key(k);
                }
                KeyCode::Char('u') if ctrl => {
                    text.key(k);
                }
                // Another key the ask names (ctrl+e, say) answers it, before
                // the line could take it: a plugin's keys keep working.
                _ if ask.keys.iter().any(|(key, _, _)| key == name) => {
                    let ask = self.ask.take().expect("checked");
                    return Outcome::Ask(
                        name.to_string(),
                        ask.input.map(|(_, t)| t.into_string()),
                        row,
                    );
                }
                _ => {
                    text.key(k);
                }
            }
            return Outcome::Stay;
        }
        if name == "esc" || ask.keys.iter().any(|(key, _, _)| key == name) {
            self.ask = None;
            return Outcome::Ask(name.to_string(), None, row);
        }
        Outcome::Stay
    }

    /// A paste: its first line goes in at the caret of an ask's line, else
    /// of the filter while it is being typed; anywhere else it is dropped.
    pub fn paste(&mut self, text: &str) -> Outcome {
        let line = text.lines().next().unwrap_or("");
        if let Some(ask) = self.ask.as_mut() {
            if let Some((_, t)) = ask.input.as_mut() {
                t.insert_str(line);
            }
            return Outcome::Stay;
        }
        if self.filtering && !self.adopting && self.query.insert_str(line) == Edit::Changed {
            self.typed = true;
            return self.query_changed();
        }
        Outcome::Stay
    }

    /// `s:push`: this view goes under, the new one is shown.
    pub fn push(&mut self, mut view: Back) {
        std::mem::swap(&mut self.status, &mut view.status);
        std::mem::swap(&mut self.subtitle, &mut view.subtitle);
        std::mem::swap(&mut self.count, &mut view.count);
        std::mem::swap(&mut self.filter, &mut view.filter);
        std::mem::swap(&mut self.query, &mut view.query);
        std::mem::swap(&mut self.keys, &mut view.keys);
        std::mem::swap(&mut self.alts, &mut view.alts);
        std::mem::swap(&mut self.card, &mut view.card);
        std::mem::swap(&mut self.body, &mut view.body);
        std::mem::swap(&mut self.sel, &mut view.sel);
        self.ask = None;
        self.filtering = false;
        self.scroll.set(0);
        // One level: pushing over a pushed view replaces it, and esc still
        // goes back to the list.
        if self.back.is_none() {
            self.back = Some(Box::new(view));
        }
    }

    /// Back to the view under a push, with its selection.
    pub fn pop(&mut self) {
        let Some(view) = self.back.take() else {
            return;
        };
        let v = *view;
        self.status = v.status;
        self.subtitle = v.subtitle;
        self.count = v.count;
        self.filter = v.filter;
        self.query = v.query;
        self.keys = v.keys;
        self.alts = v.alts;
        self.card = v.card;
        self.body = v.body;
        self.sel = v.sel;
        self.ask = None;
        self.filtering = false;
    }

    /// The options group `o` opens: the selected row's, else the screen's.
    pub fn options_group(&self) -> Option<String> {
        self.selected()
            .and_then(|r| r.group.clone())
            .or_else(|| self.group.clone())
    }

    fn query_changed(&mut self) -> Outcome {
        match self.filter {
            Filter::Plugin => Outcome::Query(self.query.to_string()),
            _ => {
                if let Some(r) = self.selected() {
                    self.sel = Some(r.id.clone());
                }
                Outcome::Stay
            }
        }
    }

    /// A key the plugin bound: on the selected row first, then the screen's.
    fn plugin_key(&self, name: &str) -> Outcome {
        if self.plugin_binds(name) {
            let row = self.selected().map(|r| r.id.clone());
            return Outcome::Key(name.to_string(), row);
        }
        Outcome::Stay
    }

    /// Whether the plugin binds this key, on the selected row or the screen.
    fn plugin_binds(&self, name: &str) -> bool {
        let on_row = self.selected().is_some_and(|r| {
            r.keys.iter().any(|(k, _)| k == name) || r.alts.iter().any(|(_, a)| a == name)
        });
        on_row
            || self.keys.iter().any(|(k, _)| k == name)
            || self.alts.iter().any(|(_, a)| a == name)
    }

    /// The area the screen takes of `free`, the terminal's less the bar.
    pub fn rect(&self, free: Rect) -> (u16, u16, u16, u16) {
        if self.peek {
            let h = 3.min(free.h);
            return (free.x, free.bottom() - h, free.w, h);
        }
        let pw = panel_width(free.w);
        (free.right() - pw, free.y, pw, free.h)
    }

    pub fn draw(&self, w: u16, h: u16, free: Rect, lines: &Lines, style: BorderStyle) -> Grid {
        let mut s = Grid::new(w, h);
        let (x, y, pw, ph) = self.rect(free);
        if self.peek {
            if let Some(row) = self.selected().cloned() {
                self.draw_peek(&mut s, x as i32, y as i32, pw as i32, &row, lines, style);
            }
        } else {
            self.draw_screen(
                &mut s, x as i32, y as i32, pw as i32, ph as i32, lines, style,
            );
        }
        s
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_screen(
        &self,
        s: &mut Grid,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        b: &Lines,
        style: BorderStyle,
    ) {
        let none = style == BorderStyle::None;
        let bst = st("mode_bg").bg(bst_bg(none));
        let rst = st("border_inactive").bg("toast_bg");
        let hch = if style == BorderStyle::Ascii {
            '-'
        } else {
            '─'
        };
        s.fill(x, y, w, h, st("toast_fg").bg("toast_bg"));
        s.boxed(x, y, w, h, b, bst);
        let body_blocks = self.shown_body();
        let heads: Vec<(String, Option<String>)> = body_blocks
            .iter()
            .filter_map(|b| match b {
                Block::Heading { text, count, .. } => Some((text.clone(), count.clone())),
                _ => None,
            })
            .collect();
        let wide = w >= 90;
        let use_index = wide && heads.len() >= 2;
        let ix = if use_index { 22 } else { 0 };
        let sep_x = x + 1 + ix;
        let x0 = if use_index { sep_x + 2 } else { x + 2 };
        let cw = (x + w - 2) - x0;
        let items = layout_folded(&body_blocks, cw, 2, &|id| self.is_folded(id));
        // What can be selected: a row, or a heading that has an id.
        let pick = |it: &Line| -> Option<String> {
            match it {
                Line::Row(r) if r.select => Some(r.id.clone()),
                Line::Head(h) => h.id.clone(),
                _ => None,
            }
        };
        let sel_idx = items
            .iter()
            .position(|it| pick(it).is_some_and(|id| Some(&id) == self.sel.as_ref()))
            .or_else(|| items.iter().position(|it| pick(it).is_some()));
        let sel_row = sel_idx.and_then(|i| match &items[i] {
            Line::Row(r) => Some(r.clone()),
            Line::Head(h) => h.id.as_deref().and_then(|id| self.body_row(id)).cloned(),
            _ => None,
        });

        let q_y = y + 1;
        let r1 = y + 2;
        let list_top = y + 3;
        let foot_y = y + h - 2;
        let rule2 = foot_y - 1;
        let body = rule2 - list_top;
        let mut d: i32 = 0;
        if sel_row.as_ref().is_some_and(|r| !r.detail.is_empty()) {
            if self.detail_rows.get() == 0 {
                let want = if self.detail == 0 {
                    3
                } else {
                    self.detail as i32
                };
                let rows = want.max(body / 5).min((body as f64 * 0.4).floor() as i32);
                self.detail_rows.set(rows.max(0) as usize);
            }
            d = self.detail_rows.get() as i32;
            if body - d - 1 < 5 {
                d = 0;
            }
        }
        // An ask takes the detail area, at its fixed height; on a screen too
        // short for a detail, all but 3 rows of the list.
        if let Some(ask) = &self.ask
            && d == 0
        {
            let want = layout_blocks(&ask.blocks, cw, 0).len() as i32;
            d = want.min((body - 4).max(1));
        }
        let rule1 = if d > 0 { rule2 - d - 1 } else { rule2 };
        let l = rule1 - list_top;
        let h_rule = |s: &mut Grid, yy: i32, j: Option<char>| {
            for i in x + 1..x + w - 1 {
                s.set(i, yy, b.h, rst);
            }
            s.set(x, yy, b.lt, bst);
            s.set(x + w - 1, yy, b.rt, bst);
            if use_index && let Some(j) = j {
                s.set(sep_x, yy, j, rst);
            }
        };
        h_rule(s, r1, Some(b.x));
        if d > 0 {
            h_rule(s, rule1, Some(b.bt));
        }
        h_rule(s, rule2, if d > 0 { None } else { Some(b.bt) });
        if use_index {
            for yy in y + 1..rule1 {
                if yy != r1 {
                    s.set(sep_x, yy, b.v, rst);
                }
            }
            s.set(sep_x, y, b.tt, bst);
        }

        s.put(
            x + 2,
            y,
            &format!(" {} ", self.title),
            st("toast_fg").bg(bst_bg(none)).bold(),
        );
        if let Some((t, role)) = &self.status {
            let t = format!(" {t} ");
            let mut stl = role_st(*role, false, true);
            stl.bg = Some(Paint::Role(bst_bg(none)));
            s.put(x + w - 2 - len(&t), y, &t, stl);
        }
        let mut bottom: Vec<(&str, &str)> = Vec::new();
        if self.back.is_some() {
            bottom.push(("esc", "back"));
        } else {
            if self.options {
                bottom.push(("o", "options"));
            }
            // esc clears a filter before it closes the screen.
            let clears = self.typed && !self.query.is_empty();
            bottom.push(("esc", if clears { "clear" } else { "close" }));
        }
        put_edge_keys(s, x + w - 2, y + h - 1, &bottom, bst_bg(none));

        // The first row: the filter, or the plugin's subtitle; its count.
        let count = self.count.clone().unwrap_or_default();
        let caret = St::default().bg("toast_fg");
        if let Some((prefix, text)) = self.ask.as_ref().and_then(|a| a.input.as_ref()) {
            // An ask's line, in the filter's place, scrolled in its width
            // to keep the caret in view.
            let qx = s.put(x0, q_y, prefix, st("bar_accent").bold());
            let room = (x0 + cw - qx - 1).max(1) as usize;
            s.put_view(
                qx + 1,
                q_y,
                &text.view(room),
                st("toast_fg").bold(),
                Some(caret),
            );
        } else if self.filter != Filter::Off {
            if !self.query.is_empty() {
                let qx = s.put(x0, q_y, "/", st("bar_accent").bold());
                let gap = if count.is_empty() { 0 } else { len(&count) + 1 };
                let room = (x0 + cw - qx - 1 - gap).max(1) as usize;
                s.put_view(
                    qx + 1,
                    q_y,
                    &self.query.view(room),
                    st("toast_fg").bold(),
                    self.filtering.then_some(caret),
                );
            } else {
                let qx = s.put(x0, q_y, "/", st("bar_dim").bold());
                if self.filtering {
                    s.set(qx, q_y, ' ', St::default().bg("toast_fg"));
                } else {
                    s.put(qx + 1, q_y, "filter", st("bar_dim"));
                }
            }
        } else if let Some(sub) = &self.subtitle {
            s.put(x0, q_y, &trunc(sub, cw - len(&count) - 2), st("bar_dim"));
        }
        if !count.is_empty() && self.ask.as_ref().is_none_or(|a| a.input.is_none()) {
            s.put(x0 + cw - len(&count), q_y, &count, st("bar_dim"));
        }

        // The index of headings, on a wide screen.
        if use_index {
            s.put(x + 2, q_y, "Groups", st("bar_dim"));
            let cur_head = sel_idx.and_then(|si| {
                (0..=si).rev().find_map(|i| match &items[i] {
                    Line::Head(h) => Some(h.text.clone()),
                    _ => None,
                })
            });
            for (i, (text, cnt)) in heads.iter().enumerate() {
                let gy = list_top + i as i32;
                let cur = cur_head.as_ref() == Some(text);
                s.put(
                    x + 2,
                    gy,
                    if cur { "›" } else { " " },
                    st("bar_accent").bold(),
                );
                s.put(
                    x + 4,
                    gy,
                    &trunc(text, 13),
                    if cur {
                        st("toast_fg").bold()
                    } else {
                        st("toast_fg")
                    },
                );
                let c = cnt.clone().unwrap_or_default();
                s.put(sep_x - 1 - len(&c), gy, &c, st("bar_dim"));
            }
        }

        // The list.
        let mut off: i32 = match sel_idx {
            Some(si) => {
                let mut hi = si;
                while hi > 0 && !matches!(items[hi], Line::Head(..)) {
                    hi -= 1;
                }
                let mut off = hi as i32;
                if si as i32 - off >= l {
                    off = si as i32 - l + 3;
                }
                off
            }
            None => self.scroll.get() as i32,
        };
        off = off.clamp(0, (items.len() as i32 - l).max(0));
        if sel_idx.is_none() {
            self.scroll.set(off as usize);
        }
        let mut rows_at = Vec::new();
        if items.is_empty() {
            s.put(
                x0,
                list_top,
                self.empty.as_deref().unwrap_or("nothing here"),
                st("bar_dim"),
            );
        }
        for i in 0..l {
            let Some(it) = items.get((off + i) as usize) else {
                break;
            };
            let is_sel = sel_idx == Some((off + i) as usize);
            if let Some(id) = pick(it) {
                rows_at.push(((list_top + i) as u16, id));
            }
            draw_line(s, it, x0, list_top + i, cw, 2, is_sel, &self.query, hch);
        }
        *self.rows_at.borrow_mut() = rows_at;
        if items.len() as i32 > l {
            let th = ((l * l) as f64 / items.len() as f64).round().max(1.0) as i32;
            let tp =
                (off as f64 / (items.len() as i32 - l) as f64 * (l - th) as f64).round() as i32;
            let tch = match style {
                BorderStyle::Thick => '█',
                BorderStyle::Ascii => '#',
                BorderStyle::None => '▐',
                _ => '┃',
            };
            for i in 0..th {
                s.set(
                    x + w - 1,
                    list_top + tp + i,
                    tch,
                    st("toast_fg").bg(bst_bg(none)),
                );
            }
        }

        // The detail of the selected row, or the ask.
        let detail = match (&self.ask, &sel_row) {
            (Some(a), _) => Some(&a.blocks),
            (None, Some(r)) => Some(&r.detail),
            _ => None,
        };
        if d > 0
            && let Some(blocks) = detail
        {
            for (i, it) in fit_detail(blocks, d as usize, cw).iter().enumerate() {
                draw_line(s, it, x0, rule1 + 1 + i as i32, cw, 0, false, "", hch);
            }
        }

        // The rule above the keys: a line of status on the left, the keys
        // it names on the right, in the rule itself.
        if let Some(segs) = &self.rule {
            let right_w = if self.rule_keys.is_empty() {
                0
            } else {
                self.rule_keys
                    .iter()
                    .map(|(k, l)| len(k) + 1 + len(l))
                    .sum::<i32>()
                    + 3 * (self.rule_keys.len() as i32 - 1)
                    + 3
            };
            let max_x = x + w - 2 - right_w - 1;
            let mut rx = s.put(x + 2, rule2, " ", rst);
            for (t, role) in segs {
                let room = max_x - rx - 1;
                if room <= 0 {
                    break;
                }
                let mut stl = role_st(*role, false, false);
                stl.bg = Some(Paint::Role("toast_bg"));
                rx = s.put(rx, rule2, &trunc(t, room), stl);
            }
            s.put(rx, rule2, " ", rst);
            if !self.rule_keys.is_empty() {
                let pairs: Vec<(&str, &str)> = self
                    .rule_keys
                    .iter()
                    .map(|(k, l)| (k.as_str(), l.as_str()))
                    .collect();
                put_edge_keys(s, x + w - 2, rule2, &pairs, "toast_bg");
            }
        }

        if let Some(ask) = &self.ask {
            put_answers(s, x0, foot_y, &ask.keys);
        } else if let Some(text) = &self.footer {
            s.put(x0, foot_y, &trunc(text, cw), st("bar_dim"));
        } else {
            let foot = self.foot_keys(sel_row.as_ref(), wide, heads.len() >= 2);
            put_keys(s, x0, foot_y, &foot, x0 + cw);
        }

        if self.help {
            let ch = 3 + self.card.len() as i32 + self.ranma_keys().len() as i32;
            let cy = if ch > h - 4 { y + 1 } else { y + 2 };
            self.draw_keys_card(s, x + (w - 40) / 2, cy, b, style);
        }
    }

    fn foot_keys(&self, row: Option<&Row>, wide: bool, grouped: bool) -> Vec<(String, String)> {
        let mut k: Vec<(String, String)> = Vec::new();
        if let Some(id) = row.and(self.selected_fold())
            && self.query.is_empty()
        {
            let what = if self.is_folded(&id) { "open" } else { "fold" };
            k.push(("enter".into(), what.into()));
        }
        if let Some(r) = row {
            k.extend(value_keys(&r.value));
            k.extend(paired(&r.keys, &r.alts));
        }
        k.extend(paired(&self.keys, &self.alts));
        if wide {
            if self.filter != Filter::Off {
                k.push(("/".into(), "filter".into()));
            }
            if grouped {
                k.push(("tab".into(), "next group".into()));
            }
            if row.is_some() && !self.binds_space() {
                k.push(("space".into(), "peek".into()));
            }
        }
        k
    }

    fn ranma_keys(&self) -> Vec<(String, String)> {
        let rows = !self.rows().is_empty();
        let mut k = vec![(
            "↑↓ j k".to_string(),
            if rows { "move" } else { "scroll" }.to_string(),
        )];
        let heads = self
            .body
            .iter()
            .filter(|b| matches!(b, Block::Heading { .. }))
            .count();
        if heads >= 2 {
            k.push(("tab".into(), "next group".into()));
        }
        match self.filter {
            Filter::Off => {}
            Filter::Plugin => k.push(("/".into(), "search again".into())),
            Filter::Names => k.push(("/".into(), "filter by name".into())),
        }
        if rows && !self.binds_space() {
            k.push(("space".into(), "peek at the panes".into()));
        }
        // A card that explains `o` itself (a plugin manager's `o` is the
        // selected plugin's options) has the last word on it.
        if self.options && !self.card.iter().any(|(key, _, _)| key == "o") {
            k.push(("o".into(), format!("{} options", self.title)));
        }
        k.push(("esc".into(), "close".into()));
        k
    }

    fn draw_keys_card(&self, s: &mut Grid, x: i32, y: i32, b: &Lines, style: BorderStyle) {
        let rk = self.ranma_keys();
        let w = 40;
        let h = 3 + self.card.len() as i32 + rk.len() as i32;
        let hch = if style == BorderStyle::Ascii {
            '-'
        } else {
            '─'
        };
        s.fill(x, y, w, h, st("toast_fg").bg("bg"));
        s.boxed(x, y, w, h, b, st("bar_accent").bg("bg"));
        s.put(x + 2, y, " keys ", st("toast_fg").bg("bg").bold());
        let mut yy = y + 1;
        for (k, what, state) in &self.card {
            s.put(x + 2, yy, k, st("bar_accent").bold());
            let room = w - 13 - state.as_ref().map(|t| len(t) + 1).unwrap_or(0);
            s.put(x + 11, yy, &trunc(what, room), st("toast_fg"));
            if let Some(t) = state {
                s.put(x + w - 2 - len(t), yy, t, st("bar_dim"));
            }
            yy += 1;
        }
        let mut px = s.put(x + 2, yy, "ranma ", st("bar_dim"));
        while px < x + w - 2 {
            s.set(px, yy, hch, st("border_inactive"));
            px += 1;
        }
        yy += 1;
        for (k, what) in rk {
            s.put(x + 2, yy, &k, st("bar_accent").bold());
            s.put(x + 11, yy, &what, st("toast_fg"));
            yy += 1;
        }
        s.put(x + 2, y + h - 1, " any key ", st("bar_dim").bg("bg"));
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_peek(
        &self,
        s: &mut Grid,
        x: i32,
        y: i32,
        w: i32,
        row: &Row,
        b: &Lines,
        style: BorderStyle,
    ) {
        let none = style == BorderStyle::None;
        let bst = st("mode_bg").bg(bst_bg(none));
        s.fill(x, y, w, 3, st("toast_fg").bg("toast_bg"));
        s.boxed(x, y, w, 3, b, bst);
        s.put(
            x + 2,
            y,
            &format!(" {} · peek ", self.title),
            st("toast_fg").bg(bst_bg(none)).bold(),
        );
        if let Some((t, role)) = &self.status {
            let t = format!(" {t} ");
            let mut stl = role_st(*role, false, true);
            stl.bg = Some(Paint::Role(bst_bg(none)));
            s.put(x + w - 2 - len(&t), y, &t, stl);
        }
        draw_row(s, x + 2, y + 1, w - 4, row, true, "");
        let first = paired(&row.keys, &row.alts).into_iter().next();
        let mut pairs: Vec<(&str, &str)> = vec![("space", "back")];
        if let Some((k, l)) = &first {
            pairs.push((k, l));
        }
        pairs.push(("esc", "close"));
        put_edge_keys(s, x + w - 2, y + 2, &pairs, bst_bg(none));
    }
}

/// Keys as the footer names them: a key with an all-rows form is `u/U`.
fn paired(keys: &[(String, String)], alts: &[(String, String)]) -> Vec<(String, String)> {
    keys.iter()
        .map(|(k, l)| match alts.iter().find(|(a, _)| a == k) {
            Some((_, all)) => (format!("{k}/{all}"), l.clone()),
            None => (k.clone(), l.clone()),
        })
        .collect()
}

/// An ask's answers: all of them, each key in its role, and no `? keys`
/// (as the settings panel's unsaved question).
fn put_answers(s: &mut Grid, mut x: i32, y: i32, keys: &[(String, String, Role)]) {
    for (i, (k, l, role)) in keys.iter().enumerate() {
        if i > 0 {
            x += 2;
        }
        let mut kst = if *role == Role::Normal {
            st("bar_accent")
        } else {
            st(role.theme())
        };
        kst.b = true;
        x = s.put(x, y, k, kst);
        x = s.put(x + 1, y, l, st("bar_dim"));
    }
}

fn value_keys(v: &Option<Value>) -> Vec<(String, String)> {
    let p = |k: &str, l: &str| vec![(k.to_string(), l.to_string())];
    match v {
        Some(Value::Slider { .. }) => p("←→", "step"),
        Some(Value::Choice(_)) => p("←→", "choose"),
        Some(Value::Toggle(_)) => p("←→", "flip"),
        Some(Value::Field(_)) => p("enter", "edit"),
        _ => vec![],
    }
}

/// In order, until one does not fit; `? keys` is never dropped.
fn put_keys(s: &mut Grid, mut x: i32, y: i32, keys: &[(String, String)], max_x: i32) {
    let tw = 2 + len("? keys");
    let mut first = true;
    for (k, l) in keys {
        let need = if first { 0 } else { 2 } + len(k) + 1 + len(l);
        if x + need + if first { tw - 2 } else { tw } > max_x {
            break;
        }
        if !first {
            x += 2;
        }
        x = s.put(x, y, k, st("bar_accent").bold());
        x = s.put(x + 1, y, l, st("bar_dim"));
        first = false;
    }
    if !first {
        x += 2;
    }
    x = s.put(x, y, "?", st("bar_accent").bold());
    s.put(x + 1, y, "keys", st("bar_dim"));
}

fn put_edge_keys(s: &mut Grid, xr: i32, y: i32, pairs: &[(&str, &str)], bg: &'static str) {
    let mut bl: Vec<(String, bool)> = vec![(" ".into(), false)];
    for (i, (k, l)) in pairs.iter().enumerate() {
        if i > 0 {
            bl.push((" · ".into(), false));
        }
        bl.push((k.to_string(), true));
        bl.push((format!(" {l}"), false));
    }
    bl.push((" ".into(), false));
    let mut bx = xr - bl.iter().map(|(t, _)| len(t)).sum::<i32>();
    for (t, k) in bl {
        bx = s.put(
            bx,
            y,
            &t,
            if k {
                st("bar_accent").bg(bg).bold()
            } else {
                st("bar_dim").bg(bg)
            },
        );
    }
}

/// A key as the plugin names it: `enter`, `space`, `a`, `ctrl+x`.
pub fn key_name(k: &KeyEvent) -> String {
    let base = match k.code {
        KeyCode::Up => "up".to_string(),
        KeyCode::Down => "down".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Esc => "esc".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => "backtab".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::PageUp => "pageup".into(),
        KeyCode::PageDown => "pagedown".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::Char(' ') => "space".into(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::F(n) => format!("f{n}"),
        _ => String::new(),
    };
    if k.modifiers.contains(KeyModifiers::CONTROL) && !base.is_empty() {
        format!("ctrl+{base}")
    } else if k.modifiers.contains(KeyModifiers::ALT) && !base.is_empty() {
        format!("alt+{base}")
    } else {
        base
    }
}

/// Keys ranma keeps on a plugin screen; a plugin may not bind them.
/// On a row with an editable value it also keeps ←→ `h` `l` and `enter`.
pub const RESERVED: [&str; 13] = [
    "up", "down", "j", "k", "pageup", "pagedown", "home", "end", "tab", "backtab", "/", "esc", "?",
];

// ---- badges on a pane's title edge ---------------------------------------------------

/// One plugin's mark on a pane's border.
#[derive(Debug, Clone, PartialEq)]
pub struct Badge {
    pub glyph: String,
    pub word: String,
    pub role: Role,
}

/// What a piece of the title edge is drawn as.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EdgeStyle {
    /// The title: the border's colour, bold on the focused pane.
    Title,
    /// The border's own line between islands.
    Border,
    Badge(Role),
}

/// The title and its badges in `room` cells, and the ladder's step taken.
/// As the edge narrows: words go, the title is cut (to 4 letters at least),
/// calm badges go (dim, then normal, then accent), the title's name goes,
/// urgent badges go last; the index stays.
pub fn title_run(
    sync: bool,
    idx: &str,
    name: &str,
    badges: &[Badge],
    room: i32,
    hch: char,
) -> (Vec<(String, EdgeStyle)>, usize) {
    let mut mark = if sync { "⇉ " } else { "" };
    let mut name = name.to_string();
    let mut words = true;
    let mut badges: Vec<Badge> = badges.to_vec();
    let make = |mark: &str, name: &str, words: bool, badges: &[Badge]| {
        let mut pcs = vec![(
            format!(
                " {mark}{idx}{} ",
                match (idx.is_empty(), name.is_empty()) {
                    (_, true) => String::new(),
                    // ranma's title is the user's format, passed whole as
                    // the name: no index in front of it.
                    (true, false) => name.to_string(),
                    (false, false) => format!(" {name}"),
                }
            ),
            EdgeStyle::Title,
        )];
        for b in badges {
            pcs.push((format!("{hch} "), EdgeStyle::Border));
            pcs.push((b.glyph.clone(), EdgeStyle::Badge(b.role)));
            if words && !b.word.is_empty() {
                pcs.push((format!(" {}", b.word), EdgeStyle::Badge(b.role)));
            }
            pcs.push((" ".into(), EdgeStyle::Border));
        }
        pcs
    };
    let fits = |p: &[(String, EdgeStyle)]| p.iter().map(|(t, _)| len(t)).sum::<i32>() <= room;
    let drop_calmest = |badges: &mut Vec<Badge>, keep_urgent: bool| -> bool {
        let mut best: Option<usize> = None;
        for (i, b) in badges.iter().enumerate() {
            if keep_urgent && b.role == Role::Urgent {
                continue;
            }
            if best.is_none_or(|j| b.role.calm() <= badges[j].role.calm()) {
                best = Some(i);
            }
        }
        match best {
            Some(i) => {
                badges.remove(i);
                true
            }
            None => false,
        }
    };
    let p = make(mark, &name, words, &badges);
    if fits(&p) {
        return (p, 0);
    }
    words = false;
    let p = make(mark, &name, words, &badges);
    if fits(&p) {
        return (p, 1);
    }
    let full = name.clone();
    let mut n = len(&full) - 1;
    while n >= 5 {
        name = trunc(&full, n);
        let p = make(mark, &name, words, &badges);
        if fits(&p) {
            return (p, 2);
        }
        n -= 1;
    }
    while !fits(&make(mark, &name, words, &badges)) && drop_calmest(&mut badges, true) {}
    let p = make(mark, &name, words, &badges);
    if fits(&p) {
        return (p, 3);
    }
    name.clear();
    let p = make(mark, &name, words, &badges);
    if fits(&p) {
        return (p, 4);
    }
    while !fits(&make(mark, &name, words, &badges)) && drop_calmest(&mut badges, false) {}
    let p = make(mark, &name, words, &badges);
    if fits(&p) {
        return (p, 5);
    }
    mark = "";
    (make(mark, &name, words, &badges), 6)
}

// ---- tooltips ----------------------------------------------------------------------

/// A tooltip's line: segments of text, each in a role (strong or not).
pub type TipLine = Vec<(String, Role, bool)>;

/// A tooltip is at most this many cells wide, border and padding included
/// (the handoff's "small box anchored to one cell", PLUGIN_PANEL.md,
/// "Tooltips"): a longer line wraps inside it rather than widening it over
/// the pane it describes (DESIGN.md, "Tooltips wrap inside 52 cells").
pub const TOOLTIP_MAX_W: i32 = 52;

/// The cells a character takes on the screen: two for a wide one, none for a
/// control or combining one (the grid has no cell to put those in).
fn cells(c: char) -> i32 {
    unicode_width::UnicodeWidthChar::width(c).unwrap_or(0) as i32
}

/// The cells a tooltip line takes.
fn tip_width(l: &TipLine) -> i32 {
    l.iter().flat_map(|(t, _, _)| t.chars()).map(cells).sum()
}

/// A tooltip line wrapped to `w` cells. It breaks at spaces, and the spaces
/// it breaks at are dropped; a word longer than a row starts a row of its own
/// and is broken where each row ends (as a toast breaks one); a wide
/// character counts two cells and is never split. Each piece keeps its role.
pub(crate) fn wrap_tip(line: &TipLine, w: i32) -> Vec<TipLine> {
    type C = (char, Role, bool, i32);
    let w = w.max(1);
    let all: Vec<C> = line
        .iter()
        .flat_map(|(t, r, s)| t.chars().map(move |c| (c, *r, *s, cells(c))))
        .collect();
    let width = |r: &[C]| r.iter().map(|c| c.3).sum::<i32>();
    let mut rows: Vec<Vec<C>> = vec![Vec::new()];
    let mut i = 0;
    while i < all.len() {
        let space = all[i].0 == ' ';
        let mut j = i;
        while j < all.len() && (all[j].0 == ' ') == space {
            j += 1;
        }
        let run = &all[i..j];
        i = j;
        let wrapped = rows.len() > 1;
        let row = rows.last_mut().expect("one row at least");
        let room = w - width(row);
        if space {
            if row.is_empty() && wrapped {
                // A row the wrap started does not begin with the spaces it broke at.
            } else if width(run) <= room {
                row.extend_from_slice(run);
            } else {
                rows.push(Vec::new());
            }
            continue;
        }
        if width(run) <= room {
            row.extend_from_slice(run);
            continue;
        }
        if width(run) <= w {
            rows.push(run.to_vec());
            continue;
        }
        if !row.iter().all(|c| c.0 == ' ') {
            rows.push(Vec::new());
        }
        for &c in run {
            let row = rows.last_mut().expect("one row at least");
            if !row.is_empty() && width(row) + c.3 > w {
                rows.push(Vec::new());
            }
            rows.last_mut().expect("one row at least").push(c);
        }
    }
    rows.into_iter()
        .map(|mut r| {
            while r.last().is_some_and(|c| c.0 == ' ') {
                r.pop();
            }
            let mut out: TipLine = Vec::new();
            for (c, role, strong, _) in r {
                match out.last_mut() {
                    Some((t, lr, ls)) if *lr == role && *ls == strong => t.push(c),
                    _ => out.push((c.to_string(), role, strong)),
                }
            }
            out
        })
        .collect()
}

/// A row that was cut short ends in `…`, inside `w` cells.
fn ellipsize(row: &mut TipLine, w: i32) {
    while tip_width(row) + 1 > w {
        let Some((t, _, _)) = row.last_mut() else {
            break;
        };
        t.pop();
        if t.is_empty() {
            row.pop();
        }
    }
    let role = row.last().map_or(Role::Normal, |(_, r, _)| *r);
    row.push(("…".to_string(), role, false));
}

/// A tooltip's text, from (`x0`, `y0`), `inner` cells wide.
fn tip_rows(s: &mut Grid, rows: &[TipLine], (x0, y0): (i32, i32), inner: i32) {
    for (i, l) in rows.iter().enumerate() {
        let y = y0 + i as i32;
        let end = x0 + inner;
        let mut cx = x0;
        'row: for (t, role, strong) in l {
            let st = role_st(*role, false, *strong);
            for c in t.chars() {
                let n = cells(c);
                if n == 0 {
                    continue;
                }
                if cx + n > end {
                    break 'row;
                }
                s.set(cx, y, c, st);
                // The cell a wide character spills into stays blank, so the
                // terminal draws the character across both.
                for k in 1..n {
                    s.set(cx + k, y, ' ', st);
                }
                cx += n;
            }
        }
    }
}

/// A tooltip anchored at (`ax`, `ay`), inside `area` (x, y, w, h): below the
/// anchor when it fits, else above, never over the anchor's row; its left edge
/// 3 cells before the anchor, pushed left at the right edge; a tick on the
/// near border in the anchor's column. Lines longer than the tooltip's
/// widest ([`TOOLTIP_MAX_W`]) wrap. When it fits on neither side, it takes
/// the roomier one and its last row ends in `…`; with no room for one row it
/// is not drawn (width and height 0). Returns where it went.
#[allow(clippy::too_many_arguments)]
pub fn draw_tooltip(
    s: &mut Grid,
    ax: i32,
    ay: i32,
    title: Option<&str>,
    body: &[TipLine],
    area: (i32, i32, i32, i32),
    b: &Lines,
    style: BorderStyle,
) -> (i32, i32, i32, i32) {
    let (axx, ayy, aw, ah) = area;
    let mut lines: Vec<TipLine> = Vec::new();
    if let Some(t) = title {
        lines.push(vec![(t.to_string(), Role::Normal, true)]);
    }
    lines.extend(body.iter().cloned());
    let max_w = TOOLTIP_MAX_W.min(aw);
    let inner = (max_w - 4)
        .min(lines.iter().map(tip_width).max().unwrap_or(0))
        .max(1);
    let mut rows: Vec<TipLine> = lines.iter().flat_map(|l| wrap_tip(l, inner)).collect();
    let w = inner + 4;
    let want = rows.len() as i32 + 2;
    let room_below = ayy + ah - (ay + 1);
    let room_above = ay - ayy;
    let below = want <= room_below || (want > room_above && room_below >= room_above);
    let room = if below { room_below } else { room_above };
    if room < 3 {
        return (ax, ay, 0, 0);
    }
    if want > room {
        rows.truncate((room - 2) as usize);
        if let Some(last) = rows.last_mut() {
            ellipsize(last, inner);
        }
    }
    let h = rows.len() as i32 + 2;
    let ty = if below { ay + 1 } else { ay - h };
    let mut tx = ax - 3;
    if tx + w > axx + aw {
        tx = axx + aw - w;
    }
    if tx < axx {
        tx = axx;
    }
    let none = style == BorderStyle::None;
    let bst = st("bar_dim").bg(bst_bg(none));
    s.fill(tx, ty, w, h, st("toast_fg").bg("toast_bg"));
    s.boxed(tx, ty, w, h, b, bst);
    if !none {
        s.set(
            ax,
            if below { ty } else { ty + h - 1 },
            if below { b.bt } else { b.tt },
            bst,
        );
    }
    tip_rows(s, &rows, (tx + 2, ty + 1), inner);
    (tx, ty, w, h)
}

/// A tooltip's rows, its title first, wrapped to `inner` cells.
fn side_tip_rows(title: Option<&str>, body: &[TipLine], w: u16) -> (i32, Vec<TipLine>) {
    let mut lines: Vec<TipLine> = Vec::new();
    if let Some(t) = title {
        lines.push(vec![(t.to_string(), Role::Normal, true)]);
    }
    lines.extend(body.iter().cloned());
    let inner = (TOOLTIP_MAX_W.min(w as i32) - 4)
        .min(lines.iter().map(tip_width).max().unwrap_or(0))
        .max(1);
    let rows = lines.iter().flat_map(|l| wrap_tip(l, inner)).collect();
    (inner, rows)
}

/// The cells [`draw_side_tooltip`] takes, of `w` by `h` at most.
pub fn side_tip_size(title: Option<&str>, body: &[TipLine], w: u16, h: u16) -> (u16, u16) {
    let (inner, rows) = side_tip_rows(title, body, w);
    ((inner as u16 + 4).min(w), (rows.len() as u16 + 2).min(h))
}

/// A tooltip beside a bar on the left or right (card c525): the box of
/// [`draw_tooltip`], in `at`, with its tick on the side facing the bar, on
/// the row `ay` of what it is about. `border` is its border's colour role.
#[allow(clippy::too_many_arguments)]
pub fn draw_side_tooltip(
    s: &mut Grid,
    at: Rect,
    ay: i32,
    bar_on_right: bool,
    title: Option<&str>,
    body: &[TipLine],
    border: &'static str,
    b: &Lines,
    style: BorderStyle,
) {
    let (tx, ty, w, h) = (at.x as i32, at.y as i32, at.w as i32, at.h as i32);
    if w < 5 || h < 3 {
        return;
    }
    let (inner, mut rows) = side_tip_rows(title, body, at.w);
    if rows.len() > (h - 2) as usize {
        rows.truncate((h - 2) as usize);
        if let Some(last) = rows.last_mut() {
            ellipsize(last, inner);
        }
    }
    let none = style == BorderStyle::None;
    let bst = st(border).bg(bst_bg(none));
    s.fill(tx, ty, w, h, st("toast_fg").bg("toast_bg"));
    s.boxed(tx, ty, w, h, b, bst);
    if !none && ay > ty && ay < ty + h - 1 {
        let (x, tick) = if bar_on_right {
            (tx + w - 1, b.lt)
        } else {
            (tx, b.rt)
        };
        s.set(x, ay, tick, bst);
    }
    tip_rows(s, &rows, (tx + 2, ty + 1), inner);
}

/// `key label  key label`, as the footer draws keys.
pub fn key_line(pairs: &[(&str, &str)]) -> TipLine {
    let mut out = Vec::new();
    for (i, (k, l)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push(("  ".to_string(), Role::Normal, false));
        }
        out.push((k.to_string(), Role::Accent, true));
        out.push((format!(" {l}"), Role::Dim, false));
    }
    out
}

#[cfg(test)]
#[path = "screen_manager_tests.rs"]
mod manager_tests;

#[cfg(test)]
mod tests {
    use super::*;

    const MOCK: &str = include_str!("../doc/handoffs/done/PLUGIN_PANEL_MOCK.txt");

    fn mock(title: &str) -> Vec<String> {
        let mut lines = MOCK.lines().skip_while(|l| *l != format!("## {title}"));
        assert!(lines.next().is_some(), "no scene `{title}` in the mock");
        lines
            .take_while(|l| !l.starts_with("## "))
            .map(str::to_string)
            .collect()
    }

    /// Columns `x0..x1` of a mock row, padded (the mock's rows are trimmed).
    fn cut(row: &str, x0: u16, x1: u16) -> String {
        let mut s: String = row
            .chars()
            .skip(x0 as usize)
            .take((x1 - x0) as usize)
            .collect();
        while (s.chars().count() as u16) < x1 - x0 {
            s.push(' ');
        }
        s
    }

    fn compare(
        g: &Grid,
        want: &[String],
        x0: u16,
        x1: u16,
        rows: std::ops::Range<u16>,
        what: &str,
    ) {
        for y in rows {
            let exp = want
                .get(y as usize)
                .map(|r| cut(r, x0, x1))
                .unwrap_or_else(|| " ".repeat((x1 - x0) as usize));
            assert_eq!(g.text(x0, x1, y), exp, "{what}, row {y}");
        }
    }

    fn s(t: &str) -> String {
        t.to_string()
    }
    fn keys(k: &[(&str, &str)]) -> Vec<(String, String)> {
        k.iter().map(|(a, b)| (s(a), s(b))).collect()
    }
    fn fact(label: &str, value: &str) -> Fact {
        Fact {
            label: s(label),
            value: s(value),
            ..Fact::default()
        }
    }
    fn log(lines: &[&str], at: Option<usize>) -> Block {
        Block::Log {
            lines: lines
                .iter()
                .map(|l| vec![(s(l), LogStyle::Plain)])
                .collect(),
            n: None,
            at,
        }
    }
    fn head(t: &str, count: Option<&str>) -> Block {
        Block::Heading {
            text: s(t),
            tag: None,
            count: count.map(s),
            row: None,
            fold: None,
        }
    }
    fn text(t: &str, role: Role, strong: bool, max: usize) -> Block {
        Block::Text {
            t: s(t),
            role,
            strong,
            max,
        }
    }

    fn agents() -> Screen {
        let facts = |ws: &str, pane: &str, cwd: &str, since: Fact| {
            Block::Facts(vec![
                fact("ws", ws),
                fact("pane", pane),
                fact("", cwd),
                since,
            ])
        };
        let api_log = [
            "> the api returns 503 under load; retry it",
            "● Reading src/client.rs",
            "● The client gives up on the first 503.",
            "  I'll retry with backoff, at most 3 times.",
            "  ⎿ Edit src/handler.rs  +14 −3",
            "Do you want to proceed?",
            "❯ 1. Yes",
            "  2. Yes, and don't ask again",
            "  3. No, tell it what to do",
        ];
        let row = |id: &str,
                   name: &str,
                   note: &str,
                   v: &str,
                   role: Role,
                   k: &[(&str, &str)],
                   detail: Vec<Block>| {
            Block::Row(Row {
                note: Some(s(note)),
                value: Some(Value::Text(s(v), role)),
                keys: keys(k),
                detail,
                ..Row::new(id, name)
            })
        };
        Screen {
            title: s("agents"),
            chip: s("AGENTS"),
            options: true,
            filter: Filter::Names,
            status: Some((s("2 need you"), Role::Urgent)),
            count: Some(s("5 agents")),
            detail: 4,
            sel: Some(s("api")),
            card: vec![
                (s("enter"), s("jump to its pane"), None),
                (s("a"), s("answer it"), Some(s("waiting"))),
                (s("x"), s("stop it: ctrl+c"), Some(s("working"))),
                (s("r"), s("run it again"), Some(s("failed"))),
                (s("d"), s("dismiss"), Some(s("ended"))),
            ],
            body: vec![
                head("Needs you", Some("2")),
                row(
                    "api",
                    "api · claude",
                    "1:code  ~/src/api",
                    "? 12m",
                    Role::Urgent,
                    &[("enter", "jump"), ("a", "answer"), ("x", "stop")],
                    vec![
                        log(&api_log, Some(5)),
                        facts(
                            "1:code",
                            "1",
                            "~/src/api",
                            Fact {
                                label: s("waiting"),
                                value: s("12m"),
                                strong: true,
                                ..Fact::default()
                            },
                        ),
                    ],
                ),
                row(
                    "infra",
                    "infra · gemini",
                    "3  ~/src/infra",
                    "✗ exit 1",
                    Role::Urgent,
                    &[("enter", "jump"), ("r", "rerun"), ("d", "dismiss")],
                    vec![
                        log(
                            &[
                                "✗ terraform plan failed: provider not configured",
                                "exited 1",
                            ],
                            None,
                        ),
                        facts("3", "2", "~/src/infra", fact("ended", "3m ago")),
                    ],
                ),
                head("Working", Some("2")),
                row(
                    "web",
                    "web · codex",
                    "1:code  ~/src/web",
                    "● 4m",
                    Role::Accent,
                    &[("enter", "jump"), ("x", "stop")],
                    vec![
                        log(
                            &[
                                "• Updated src/settings/form.tsx",
                                "• Running npm test -- settings",
                                "  PASS form.test.tsx (12)",
                                "  RUNS api.test.tsx",
                            ],
                            None,
                        ),
                        facts("1:code", "3", "~/src/web", fact("working", "4m")),
                    ],
                ),
                row(
                    "ranma",
                    "ranma · claude",
                    "2:web  ~/src/ranma",
                    "● 31m",
                    Role::Accent,
                    &[("enter", "jump"), ("x", "stop")],
                    vec![
                        log(&["● Running cargo test -q", "  ⎿ 42 passed"], None),
                        facts("2:web", "1", "~/src/ranma", fact("working", "31m")),
                    ],
                ),
                head("Done", Some("1")),
                row(
                    "docs",
                    "docs · aider",
                    "2:web  ~/src/docs",
                    "✓ 2m ago",
                    Role::Dim,
                    &[("enter", "jump"), ("d", "dismiss")],
                    vec![
                        log(
                            &[
                                "Applied edit to doc/CONFIG.md",
                                "Commit 4be1c07 doc: plugin screens",
                            ],
                            None,
                        ),
                        facts("2:web", "2", "~/src/docs", fact("done", "2m ago")),
                    ],
                ),
            ],
            ..Screen::default()
        }
    }

    fn history() -> Screen {
        let l = |n: &str, rest: Vec<(&str, LogStyle)>| {
            let mut v = vec![(s(n), LogStyle::Num)];
            v.extend(rest.into_iter().map(|(t, st)| (s(t), st)));
            v
        };
        let ctx = vec![
            l(
                "−1206  ",
                vec![("test paste::upload ... ok", LogStyle::Plain)],
            ),
            l(
                "−1205  ",
                vec![("test toast::stack ... ok", LogStyle::Plain)],
            ),
            l(
                "−1204  ",
                vec![
                    ("thread 'main' ", LogStyle::Plain),
                    ("panic", LogStyle::Hit),
                    ("ked at src/layout.rs:88:5:", LogStyle::Plain),
                ],
            ),
            l(
                "−1203  ",
                vec![("attempt to subtract with overflow", LogStyle::Plain)],
            ),
            l(
                "−1202  ",
                vec![(
                    "note: run with `RUST_BACKTRACE=1` environment variable",
                    LogStyle::Plain,
                )],
            ),
        ];
        let m = |id: &str, name: &str, at: &str, n: usize| {
            Block::Row(Row {
                value: Some(Value::Text(s(at), Role::Dim)),
                keys: keys(&[("enter", "jump"), ("y", "copy"), ("c", "copy mode")]),
                detail: vec![
                    Block::Log {
                        lines: ctx.clone(),
                        n: None,
                        at: Some(2),
                    },
                    Block::Facts(vec![
                        fact("pane", "3 cargo"),
                        fact("line", at),
                        fact("", &format!("{n} of 5")),
                    ]),
                ],
                ..Row::new(id, name)
            })
        };
        Screen {
            title: s("history"),
            chip: s("HIST"),
            filter: Filter::Plugin,
            query: s("panic").into(),
            count: Some(s("5 matches")),
            detail: 6,
            sel: Some(s("m1")),
            card: vec![
                (s("enter"), s("jump: scroll the pane there"), None),
                (s("y"), s("copy the line"), None),
                (s("c"), s("copy mode at the line"), None),
            ],
            body: vec![
                Block::Heading {
                    text: s("3 cargo"),
                    tag: Some(s("scrollback")),
                    count: Some(s("5")),
                    row: None,
                    fold: None,
                },
                m(
                    "m1",
                    "thread 'main' panicked at src/layout.rs:88:5:",
                    "−1204",
                    1,
                ),
                m(
                    "m2",
                    "thread 'picker::filter' panicked at src/picker.rs:212:13:",
                    "−940",
                    2,
                ),
                m("m3", "note: panic = \"abort\" in this profile", "−611", 3),
                m(
                    "m4",
                    "thread 'tokio-rt' panicked at src/server.rs:57:22:",
                    "−388",
                    4,
                ),
                m("m5", "error: test failed (2 panics)", "−12", 5),
            ],
            ..Screen::default()
        }
    }

    fn media() -> Screen {
        let r = |id: &str, name: &str, v: Value| {
            Block::Row(Row {
                value: Some(v),
                ..Row::new(id, name)
            })
        };
        Screen {
            title: s("media"),
            chip: s("MEDIA"),
            options: true,
            status: Some((s("playing"), Role::Accent)),
            subtitle: Some(s("spotify")),
            count: Some(s("1 of 2 players")),
            sel: Some(s("vol")),
            keys: keys(&[("space", "pause"), ("n", "next"), ("p", "previous")]),
            card: vec![
                (s("space"), s("play or pause"), None),
                (s("n"), s("next track"), None),
                (s("p"), s("previous track"), None),
                (s("s"), s("switch player"), None),
            ],
            body: vec![
                head("Now playing", None),
                text("Weightless", Role::Normal, true, 4),
                text(
                    "Marconi Union · Weightless (Ambient Transmission Vol. 2)",
                    Role::Dim,
                    false,
                    1,
                ),
                Block::Space,
                Block::Progress {
                    label: s("1:42"),
                    frac: 0.21,
                    num: s("8:09"),
                },
                Block::Space,
                head("Player", Some("4")),
                r(
                    "vol",
                    "Volume",
                    Value::Slider {
                        frac: 0.6,
                        t: s("60%"),
                    },
                ),
                r("src", "Player", Value::Choice(s("spotify"))),
                r("shuf", "Shuffle", Value::Toggle(false)),
                r("rep", "Repeat", Value::Choice(s("none"))),
            ],
            ..Screen::default()
        }
    }

    fn dash() -> Screen {
        let out = [
            "Compiling serde v1.0.210",
            "Compiling mlua v0.9.9",
            "Compiling alacritty_terminal v0.24.1",
            "Compiling ratatui v0.29.0",
            "warning: unused variable: `rest`",
            "Compiling ranma v0.9.0 (~/src/ranma)",
        ];
        let run = |name: &str, v: &str, role: Role| {
            Block::Row(Row {
                select: false,
                value: Some(Value::Text(s(v), role)),
                ..Row::new(name, name)
            })
        };
        Screen {
            title: s("build"),
            chip: s("BUILD"),
            options: true,
            status: Some((s("running"), Role::Accent)),
            subtitle: Some(s("cargo build --release")),
            count: Some(s("pid 48211")),
            keys: keys(&[("c", "cancel"), ("r", "restart"), ("l", "full log")]),
            card: vec![
                (s("c"), s("cancel the build"), None),
                (s("r"), s("restart it"), None),
                (s("l"), s("open the log in a pane"), None),
            ],
            body: vec![
                head("Job", None),
                Block::Facts(vec![
                    Fact {
                        label: s("state"),
                        value: s("running"),
                        role: Role::Accent,
                        strong: false,
                    },
                    Fact {
                        label: s("elapsed"),
                        value: s("1:24"),
                        strong: true,
                        ..Fact::default()
                    },
                    fact("jobs", "8"),
                ]),
                Block::Progress {
                    label: s("crates"),
                    frac: 212.0 / 318.0,
                    num: s("212/318"),
                },
                head("Output", Some("6 of 412")),
                Block::Log {
                    lines: out
                        .iter()
                        .enumerate()
                        .map(|(i, l)| {
                            vec![(
                                s(l),
                                if i == 4 {
                                    LogStyle::Strong
                                } else {
                                    LogStyle::Plain
                                },
                            )]
                        })
                        .collect(),
                    n: None,
                    at: None,
                },
                head("Last runs", Some("3")),
                run("release · 2h ago", "✓ 2:31", Role::Dim),
                run("release · yesterday", "✗ 0:48", Role::Urgent),
                run("debug · yesterday", "✓ 0:39", Role::Dim),
            ],
            ..Screen::default()
        }
    }

    fn styles() -> [(BorderStyle, &'static str); 2] {
        [
            (BorderStyle::Rounded, "rounded"),
            (BorderStyle::None, "none"),
        ]
    }

    fn check_screen(scr: Screen, w: u16, h: u16, style: BorderStyle, title: &str) {
        let g = scr.draw(
            w,
            h,
            Rect::new(0, 0, w, h - 1),
            &Lines::of(style, None),
            style,
        );
        let (x, y, pw, ph) = scr.rect(Rect::new(0, 0, w, h - 1));
        compare(&g, &mock(title), x, x + pw, y..y + ph, title);
    }

    #[test]
    fn plugin_screens_at_80x24_are_the_handoffs_cell_for_cell() {
        for (style, name) in styles() {
            check_screen(agents(), 80, 24, style, &format!("agents · 80×24 · {name}"));
            check_screen(
                Screen {
                    help: true,
                    ..agents()
                },
                80,
                24,
                style,
                &format!("agents · 80×24 · ? keys · {name}"),
            );
            check_screen(
                Screen {
                    peek: true,
                    ..agents()
                },
                80,
                24,
                style,
                &format!("agents · 80×24 · space: peek · {name}"),
            );
            check_screen(
                history(),
                80,
                24,
                style,
                &format!("history · 80×24 · {name}"),
            );
            check_screen(
                media(),
                80,
                24,
                style,
                &format!("media player · 80×24 · {name}"),
            );
            check_screen(
                dash(),
                80,
                24,
                style,
                &format!("dashboard · 80×24 · nothing to select · {name}"),
            );
        }
    }

    #[test]
    fn plugin_screens_wide_and_nested_are_the_handoffs_cell_for_cell() {
        check_screen(
            agents(),
            200,
            50,
            BorderStyle::Rounded,
            "agents · 200×50 · rounded",
        );
        check_screen(
            agents(),
            40,
            15,
            BorderStyle::Rounded,
            "agents · nested ranma, 40×15 · rounded",
        );
    }

    /// A pane's box: x, y, w, h, synced, index, name, badges.
    type EdgePane<'a> = (i32, i32, i32, i32, bool, &'a str, &'a str, Vec<Badge>);

    /// Pane boxes with their title edges, as ranma's borders draw them.
    fn edges(g: &mut Grid, panes: &[EdgePane], b: &Lines) {
        for (x, y, w, h, sync, idx, name, badges) in panes {
            g.boxed(*x, *y, *w, *h, b, st("border_inactive"));
            let (pieces, _) = title_run(*sync, idx, name, badges, w - 3, b.h);
            let mut cx = x + 1;
            g.clip = Some((x + 1, *y, w - 2, 1));
            for (t, _) in pieces {
                cx = g.put(cx, *y, &t, st("border_inactive"));
            }
            g.clip = None;
        }
    }

    fn badge(g: &str, w: &str, role: Role) -> Badge {
        Badge {
            glyph: s(g),
            word: s(w),
            role,
        }
    }

    #[test]
    fn badges_sit_after_the_title_as_the_handoff_draws_them() {
        let want = mock("badges · 80×24 · rounded");
        let b = Lines::of(BorderStyle::Rounded, None);
        let mut g = Grid::new(80, 24);
        let (ca, cb, cc, r1, r2) = (22, 38, 20, 12, 11);
        edges(
            &mut g,
            &[
                (0, 0, ca, r1, false, "1", "nvim", vec![]),
                (
                    ca,
                    0,
                    cb,
                    r1,
                    false,
                    "2",
                    "api",
                    vec![badge("?", "waiting", Role::Urgent)],
                ),
                (
                    ca + cb,
                    0,
                    cc,
                    r1,
                    false,
                    "3",
                    "web",
                    vec![badge("●", "working", Role::Accent)],
                ),
                (
                    0,
                    r1,
                    ca,
                    r2,
                    false,
                    "4",
                    "docs",
                    vec![badge("✓", "done", Role::Dim)],
                ),
                (
                    ca,
                    r1,
                    cb,
                    r2,
                    true,
                    "5",
                    "ranma",
                    vec![
                        badge("●", "working", Role::Accent),
                        badge("✗", "build", Role::Urgent),
                    ],
                ),
                (
                    ca + cb,
                    r1,
                    cc,
                    r2,
                    false,
                    "6",
                    "infra",
                    vec![
                        badge("?", "waiting", Role::Urgent),
                        badge("✓", "build", Role::Dim),
                    ],
                ),
            ],
            &b,
        );
        for y in [0u16, 12] {
            assert_eq!(
                g.text(0, 80, y),
                cut(&want[y as usize], 0, 80),
                "title edge row {y}"
            );
        }
    }

    #[test]
    fn badges_give_way_by_the_handoffs_ladder() {
        let want = mock("badges as a pane narrows · rounded");
        let ladder = [
            "everything",
            "badge words go; glyphs stay",
            "the title is cut, to 4 letters at least",
            "calm badges go: dim, then normal, then accent",
            "the title's name goes; its index stays",
            "urgent badges go last",
            "only the index",
        ];
        let b = Lines::of(BorderStyle::Rounded, None);
        let badges = vec![
            badge("●", "working", Role::Accent),
            badge("✗", "build", Role::Urgent),
        ];
        let mut g = Grid::new(64, 30);
        for (i, w) in [44, 36, 26, 20, 14, 9, 6].into_iter().enumerate() {
            let y = 1 + i as i32 * 4;
            let (_, step) = title_run(true, "5", "api-gateway", &badges, w - 3, b.h);
            assert_eq!(step, i, "width {w}");
            g.put(
                2,
                y,
                &format!("{w} cells · {}", ladder[step]),
                st("bar_dim"),
            );
            edges(
                &mut g,
                &[(2, y + 1, w, 3, true, "5", "api-gateway", badges.clone())],
                &b,
            );
        }
        for y in 0..30 {
            assert_eq!(
                g.text(0, 64, y),
                cut(
                    want.get(y as usize).map(String::as_str).unwrap_or(""),
                    0,
                    64
                ),
                "row {y}"
            );
        }
    }

    #[test]
    fn a_title_in_the_users_format_is_cut_as_a_whole() {
        let badges = vec![badge("?", "waiting", Role::Urgent)];
        let text = |p: Vec<(String, EdgeStyle)>| p.into_iter().map(|(t, _)| t).collect::<String>();
        let (p, step) = title_run(false, "", "1 api", &badges, 40, '─');
        assert_eq!((text(p), step), (" 1 api ─ ? waiting ".to_string(), 0));
        let (p, _) = title_run(true, "", "nvim layout.rs", &badges, 14, '─');
        assert_eq!(
            text(p),
            " ⇉ nvim … ─ ? ",
            "the handoff's cut keeps the space before …"
        );
        let (p, _) = title_run(false, "", "", &badges, 40, '─');
        assert_eq!(
            text(p),
            "  ─ ? waiting ",
            "a pane with no title still shows its badge"
        );
    }

    #[test]
    fn tooltips_sit_below_or_above_and_are_pushed_in_from_the_edge() {
        let b = Lines::of(BorderStyle::Rounded, None);
        let link = trunc_mid(
            "https://github.com/masshirodev/ranma/blob/main/doc/CONFIG.md#plugins",
            44,
        );
        assert_eq!(link, "https://github.com/mas…doc/CONFIG.md#plugins");
        let keys = key_line(&[("ctrl+click", "open"), ("ctrl+b y", "copy")]);
        let mut g = Grid::new(80, 24);
        let (tx, ty, w, h) = draw_tooltip(
            &mut g,
            10,
            8,
            None,
            &[vec![(link, Role::Normal, false)], keys.clone()],
            (0, 0, 80, 23),
            &b,
            BorderStyle::Rounded,
        );
        compare(
            &g,
            &mock("tooltip over a link, mid-pane · 80×24 · rounded"),
            tx as u16,
            (tx + w) as u16,
            ty as u16..(ty + h) as u16,
            "mid-pane tooltip",
        );

        let mut g = Grid::new(80, 24);
        let line = vec![
            ("opens in ".to_string(), Role::Dim, false),
            ("1 nvim".to_string(), Role::Normal, false),
            (" at line 88".to_string(), Role::Dim, false),
        ];
        let (tx, ty, w, h) = draw_tooltip(
            &mut g,
            75,
            21,
            Some("src/layout.rs, line 88"),
            &[line, keys],
            (0, 0, 80, 23),
            &b,
            BorderStyle::Rounded,
        );
        assert!(ty + h <= 21, "above the anchor's row");
        compare(
            &g,
            &mock("tooltip at the bottom-right edge: above, pushed left · 80×24 · rounded"),
            tx as u16,
            (tx + w) as u16,
            ty as u16..(ty + h) as u16,
            "edge tooltip",
        );
    }

    fn plain(rows: &[TipLine]) -> Vec<String> {
        rows.iter()
            .map(|r| r.iter().map(|(t, _, _)| t.as_str()).collect())
            .collect()
    }

    fn one(t: &str) -> TipLine {
        vec![(t.to_string(), Role::Normal, false)]
    }

    #[test]
    fn a_tooltip_line_wraps_at_spaces_and_breaks_a_word_too_long_for_a_row() {
        assert_eq!(
            plain(&wrap_tip(&one("the quick brown fox jumps"), 10)),
            ["the quick", "brown fox", "jumps"],
            "broken at spaces, which are dropped"
        );
        assert_eq!(
            plain(&wrap_tip(&one("see https://example.com/abcdef"), 10)),
            ["see", "https://ex", "ample.com/", "abcdef"],
            "a word longer than a row starts its own and is broken at each row's end"
        );
        assert_eq!(
            plain(&wrap_tip(&one("ab  cd"), 10)),
            ["ab  cd"],
            "spaces inside a row that fits are kept (a key line's gaps)"
        );
        assert_eq!(
            plain(&wrap_tip(&one(""), 10)),
            [""],
            "an empty line stays a row"
        );
        assert_eq!(
            plain(&wrap_tip(&one("日本語のテキスト"), 5)),
            ["日本", "語の", "テキ", "スト"],
            "a wide character counts two cells and is never split"
        );
        assert_eq!(
            plain(&wrap_tip(&one("日"), 1)),
            ["日"],
            "a character wider than the row still goes somewhere"
        );
        let line = vec![
            ("opens in ".to_string(), Role::Dim, false),
            ("1 nvim".to_string(), Role::Accent, true),
            (" at line 88".to_string(), Role::Dim, false),
        ];
        assert_eq!(
            wrap_tip(&line, 12),
            vec![
                vec![
                    ("opens in ".to_string(), Role::Dim, false),
                    ("1".to_string(), Role::Accent, true),
                ],
                vec![
                    ("nvim".to_string(), Role::Accent, true),
                    (" at line".to_string(), Role::Dim, false),
                ],
                vec![("88".to_string(), Role::Dim, false)],
            ],
            "each piece keeps its role across the break"
        );
    }

    #[test]
    fn a_long_line_wraps_inside_the_tooltip_instead_of_being_cut() {
        let b = Lines::of(BorderStyle::Rounded, None);
        let url =
            "https://example.com/a/very/long/path/that/goes/on/and/on/past/the/tooltips/edge?q=1";
        let mut g = Grid::new(120, 30);
        let (tx, ty, w, h) = draw_tooltip(
            &mut g,
            10,
            5,
            Some("example.com"),
            &[one(url)],
            (0, 0, 120, 30),
            &b,
            BorderStyle::Rounded,
        );
        assert_eq!(w, TOOLTIP_MAX_W, "still at most 52 cells wide");
        assert_eq!(
            h,
            1 + 2 + 2,
            "the title, the address in two rows, the border"
        );
        let inner = (tx + 2) as u16..(tx + w - 2) as u16;
        let shown: String = (ty + 2..ty + h - 1)
            .map(|y| g.text(inner.start, inner.end, y as u16))
            .collect::<String>()
            .replace(' ', "");
        assert_eq!(shown, url, "every cell of the address is drawn");
    }

    #[test]
    fn a_wrapped_tooltip_near_the_bottom_goes_above_and_one_too_tall_is_cut() {
        let b = Lines::of(BorderStyle::Rounded, None);
        let words = "word ".repeat(60);
        // Seven rows of nine words (44 cells) and the border: 9 rows. Below row 20 of 24
        // there are 3, above it 20.
        let mut g = Grid::new(80, 24);
        let (_, ty, _, h) = draw_tooltip(
            &mut g,
            10,
            20,
            None,
            &[one(&words)],
            (0, 0, 80, 24),
            &b,
            BorderStyle::Rounded,
        );
        assert_eq!((ty, h), (11, 9), "above, the whole of it");

        // A screen of 9 rows, anchor on row 4: 4 above, 4 below. Neither
        // holds 9, so it goes below (the roomier, ties below) and its last
        // row ends in `…`.
        let mut g = Grid::new(80, 9);
        let (tx, ty, w, h) = draw_tooltip(
            &mut g,
            10,
            4,
            None,
            &[one(&words)],
            (0, 0, 80, 9),
            &b,
            BorderStyle::Rounded,
        );
        assert_eq!((ty, h), (5, 4), "inside the area, never past its bottom");
        let last = g.text((tx + 2) as u16, (tx + w - 2) as u16, (ty + 2) as u16);
        assert!(last.trim_end().ends_with('…'), "cut rows say so: {last:?}");

        let mut g = Grid::new(80, 3);
        assert_eq!(
            draw_tooltip(
                &mut g,
                10,
                1,
                None,
                &[one("x")],
                (0, 0, 80, 3),
                &b,
                BorderStyle::Rounded
            ),
            (10, 1, 0, 0),
            "no room for one row on either side: not drawn"
        );
        assert!((0..3).all(|y| g.text(0, 80, y).trim().is_empty()));
    }

    #[test]
    fn a_tooltip_counts_wide_characters_as_two_cells() {
        let b = Lines::of(BorderStyle::Rounded, None);
        let mut g = Grid::new(80, 24);
        let (tx, ty, w, _) = draw_tooltip(
            &mut g,
            10,
            5,
            None,
            &[one("日本語 ok")],
            (0, 0, 80, 24),
            &b,
            BorderStyle::Rounded,
        );
        assert_eq!(w, 9 + 4, "nine cells of text, not six characters");
        assert_eq!(
            g.text((tx + 2) as u16, (tx + w - 2) as u16, (ty + 1) as u16),
            "日 本 語  ok",
            "each wide character leaves its second cell blank for the terminal"
        );
    }

    #[test]
    fn blocks_shrink_as_the_handoff_charts_them() {
        let want = mock("what shrinks: each block by list width · rounded");
        let blocks: Vec<(&str, Block, bool)> = vec![
            ("heading", head("Working", Some("2")), false),
            (
                "row, text",
                Block::Row(Row {
                    note: Some(s("1:code  ~/src/web")),
                    value: Some(Value::Text(s("● 4m"), Role::Accent)),
                    ..Row::new("a", "web · codex")
                }),
                true,
            ),
            (
                "row, slider",
                Block::Row(Row {
                    value: Some(Value::Slider {
                        frac: 0.6,
                        t: s("60%"),
                    }),
                    ..Row::new("b", "Volume")
                }),
                false,
            ),
            (
                "row, field",
                Block::Row(Row {
                    mark: Some((s("•"), Role::Normal)),
                    value: Some(Value::Field(s(" {index}[ {program}] "))),
                    ..Row::new("c", "Title format")
                }),
                false,
            ),
            (
                "text",
                text(
                    "Pick an agent to jump to its pane; a answers it without leaving the list.",
                    Role::Normal,
                    false,
                    4,
                ),
                false,
            ),
            (
                "facts",
                Block::Facts(vec![
                    fact("ws", "1:code"),
                    fact("pane", "1"),
                    fact("", "~/src/api"),
                    Fact {
                        label: s("waiting"),
                        value: s("12m"),
                        strong: true,
                        ..Fact::default()
                    },
                ]),
                false,
            ),
            (
                "progress",
                Block::Progress {
                    label: s("1:42"),
                    frac: 0.21,
                    num: s("8:09"),
                },
                false,
            ),
            (
                "log",
                log(
                    &[
                        "Compiling alacritty_terminal v0.24.1",
                        "Compiling ranma v0.9.0 (/home/me/src/ranma)",
                    ],
                    None,
                ),
                false,
            ),
            ("separator", Block::Sep, false),
        ];
        let per = |cw: i32| -> i32 {
            blocks
                .iter()
                .map(|(_, b, _)| layout_blocks(std::slice::from_ref(b), cw, 2).len() as i32)
                .sum()
        };
        let widths = [
            (69, "the 200×50 screen"),
            (40, "the 80×24 screen"),
            (36, "a nested ranma at 40×15"),
            (24, "narrower than ranma draws, for the record"),
        ];
        let h: i32 = widths.iter().map(|(w, _)| per(*w) + 4).sum::<i32>() + 1;
        let mut g = Grid::new(91, h as u16);
        let mut top = 1;
        for (cw, what) in widths {
            let mut y = top;
            top += per(cw) + 4;
            g.put(2, y, &format!("{cw} cells · {what}"), st("bar_dim"));
            y += 1;
            g.fill(16, y, cw + 4, per(cw) + 2, st("toast_fg").bg("toast_bg"));
            y += 1;
            for (name, b, sel) in &blocks {
                g.put(2, y, name, st("bar_dim"));
                for line in layout_blocks(std::slice::from_ref(b), cw, 2) {
                    draw_line(&mut g, &line, 18, y, cw, 2, *sel, "", '─');
                    y += 1;
                }
            }
        }
        for y in 0..h as u16 {
            assert_eq!(
                g.text(0, 91, y),
                cut(
                    want.get(y as usize).map(String::as_str).unwrap_or(""),
                    0,
                    91
                ),
                "row {y}"
            );
        }
    }

    fn press(scr: &mut Screen, k: &str) -> Outcome {
        let code = match k {
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "enter" => KeyCode::Enter,
            "esc" => KeyCode::Esc,
            "tab" => KeyCode::Tab,
            "space" => KeyCode::Char(' '),
            "pageup" => KeyCode::PageUp,
            "pagedown" => KeyCode::PageDown,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            c => KeyCode::Char(c.chars().next().unwrap()),
        };
        scr.key(&KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn page_keys_home_and_end_move_by_pages_and_to_the_ends() {
        let mut a = agents();
        let ids: Vec<String> = a.rows().iter().map(|r| r.id.clone()).collect();
        assert!(ids.len() > 3, "the mock needs a few rows");
        press(&mut a, "end");
        assert_eq!(a.selected().unwrap().id, *ids.last().unwrap());
        press(&mut a, "home");
        assert_eq!(a.selected().unwrap().id, ids[0]);
        // Nothing drawn yet: a page is 10 rows, clamped to the list.
        press(&mut a, "pagedown");
        assert_eq!(a.selected().unwrap().id, ids[10.min(ids.len() - 1)]);
        // Once drawn, a page is the rows on screen less one.
        *a.rows_at.borrow_mut() = (0..3).map(|i| (i, ids[i as usize].clone())).collect();
        press(&mut a, "home");
        press(&mut a, "pagedown");
        assert_eq!(a.selected().unwrap().id, ids[2]);
        press(&mut a, "pageup");
        assert_eq!(a.selected().unwrap().id, ids[0]);
        // The same while filtering.
        press(&mut a, "/");
        press(&mut a, "end");
        assert_eq!(
            a.selected().unwrap().id,
            *a.rows().last().map(|r| &r.id).unwrap()
        );
    }

    #[test]
    fn the_selection_follows_ids_through_new_content() {
        let mut a = agents();
        assert_eq!(press(&mut a, "down"), Outcome::Stay);
        assert_eq!(a.selected().unwrap().id, "infra");
        press(&mut a, "tab");
        assert_eq!(
            a.selected().unwrap().id,
            "web",
            "tab: the next heading's first row"
        );
        // web goes: the row that took its place is selected.
        let body: Vec<Block> = a
            .body
            .iter()
            .filter(|b| !matches!(b, Block::Row(r) if r.id == "web"))
            .cloned()
            .collect();
        a.set_body(body);
        assert_eq!(a.selected().unwrap().id, "ranma");
        // Rows moving around keep the selection on the same row.
        let mut body = a.body.clone();
        body.reverse();
        a.set_body(body);
        assert_eq!(a.selected().unwrap().id, "ranma");
    }

    #[test]
    fn keys_go_to_the_row_the_screen_or_ranma() {
        let mut a = agents();
        assert_eq!(
            press(&mut a, "a"),
            Outcome::Key(s("a"), Some(s("api"))),
            "a row key"
        );
        assert_eq!(
            press(&mut a, "enter"),
            Outcome::Key(s("enter"), Some(s("api")))
        );
        assert_eq!(press(&mut a, "z"), Outcome::Stay, "nobody's key");
        assert_eq!(press(&mut a, "o"), Outcome::Options);
        assert_eq!(press(&mut a, "space"), Outcome::Peek);
        assert!(a.peek);
        assert_eq!(
            press(&mut a, "x"),
            Outcome::Key(s("x"), Some(s("api"))),
            "row keys work while peeking"
        );
        assert_eq!(press(&mut a, "space"), Outcome::Peek);
        assert!(!a.peek);
        press(&mut a, "/");
        for c in ["d", "o", "c"] {
            press(&mut a, c);
        }
        assert_eq!(a.query, "doc");
        assert_eq!(
            a.selected().unwrap().id,
            "docs",
            "the filter keeps a shown row selected"
        );
        assert_eq!(press(&mut a, "esc"), Outcome::Stay);
        assert!(a.query.is_empty());
        assert_eq!(press(&mut a, "esc"), Outcome::Close);

        let mut m = media();
        assert_eq!(
            press(&mut m, "space"),
            Outcome::Key(s("space"), Some(s("vol"))),
            "a plugin may take space"
        );
        assert_eq!(press(&mut m, "right"), Outcome::Step(s("vol"), true));
        press(&mut m, "down");
        assert_eq!(press(&mut m, "left"), Outcome::Step(s("src"), false));

        let mut h = history();
        press(&mut h, "/");
        assert_eq!(
            press(&mut h, "s"),
            Outcome::Query(s("panics")),
            "a plugin answers its own filter"
        );

        let mut d = dash();
        assert!(d.selected().is_none(), "nothing to select");
        press(&mut d, "down");
        assert_eq!(d.scroll.get(), 1, "the arrows scroll instead");
        assert_eq!(press(&mut d, "c"), Outcome::Key(s("c"), None));
    }

    // ---- hako's reworked screen (doc/handoffs/HAKO_REWORK_MOCK.txt) ----

    const HAKO: &str = include_str!("../doc/handoffs/HAKO_REWORK_MOCK.txt");

    fn hako_mock(title: &str) -> Vec<String> {
        let mut lines = HAKO.lines().skip_while(|l| *l != format!("## {title}"));
        assert!(lines.next().is_some(), "no scene `{title}` in the mock");
        lines
            .take_while(|l| !l.starts_with("## "))
            .map(str::to_string)
            .collect()
    }

    /// A heading that can be selected, folding when `fold` says so.
    fn group(id: &str, t: &str, count: &str, tag: Option<&str>, fold: Option<bool>) -> Block {
        Block::Heading {
            text: s(t),
            tag: tag.map(s),
            count: Some(s(count)),
            row: Some(Box::new(Row::new(id, t))),
            fold,
        }
    }

    fn plugin(id: &str, value: &str, role: Role) -> Block {
        Block::Row(Row {
            value: Some(Value::Text(s(value), role)),
            ..Row::new(id, id)
        })
    }

    fn hako(body: Vec<Block>) -> Screen {
        Screen {
            title: s("hako"),
            chip: s("HAKO"),
            options: true,
            filter: Filter::Plugin,
            count: Some(s("34 plugins")),
            detail: 6,
            body,
            ..Screen::default()
        }
    }

    /// Scene 2: groups that need you open, the rest folded into one line
    /// each, what is in it said in the heading's tag.
    #[test]
    fn hako_folded_groups_are_the_handoff_cell_for_cell() {
        let mut media = Row {
            value: Some(Value::Text(s("✗ load"), Role::Urgent)),
            keys: keys(&[("e", "edit"), ("u", "update"), ("l", "log")]),
            alts: keys(&[("u", "U")]),
            detail: vec![
                text(
                    "lua/media/init.lua:42: attempt to index a nil",
                    Role::Normal,
                    false,
                    1,
                ),
                text("value (field 'player')", Role::Normal, false, 1),
                text(
                    "e opens lua/media/init.lua:42 in a pane.",
                    Role::Dim,
                    false,
                    1,
                ),
                text("branch main · at 9b2d6f8 · not loaded", Role::Dim, false, 1),
                text("from lua/plugins/media.lua:1", Role::Dim, false, 1),
            ],
            ..Row::new("media.ranma", "media.ranma")
        };
        media.group = Some(s("media.ranma"));
        let mut scr = hako(vec![
            group("g:failed", "Failed", "1", None, Some(false)),
            Block::Row(media),
            group("g:updates", "Updates", "2", None, Some(false)),
            plugin("history.ranma", "↑ 3", Role::Accent),
            plugin("compose.ranma", "↑ 1", Role::Accent),
            group(
                "g:installed",
                "Installed",
                "31",
                Some("1 off · 1 slow · rest fine"),
                Some(true),
            ),
            plugin("agents.ranma", "1d ago", Role::Dim),
            group(
                "g:available",
                "Available",
                "45",
                Some("from 2 lists"),
                Some(true),
            ),
            plugin("focus.ranma", "", Role::Normal),
            group("g:lists", "Lists", "2", None, Some(true)),
            Block::Space,
            text(
                "Installed is folded while something above needs",
                Role::Dim,
                false,
                1,
            ),
            text(
                "you. enter on a folded group opens it; / opens all.",
                Role::Dim,
                false,
                1,
            ),
        ]);
        scr.status = Some((s("1 failed"), Role::Urgent));
        scr.filter = Filter::Names;
        scr.sel = Some(s("media.ranma"));
        let style = BorderStyle::Rounded;
        let g = scr.draw(
            60,
            37,
            Rect::new(0, 0, 60, 36),
            &Lines::of(style, None),
            style,
        );
        compare(
            &g,
            &hako_mock("2 · Two updates, one failed load · 60 cells"),
            0,
            60,
            0..36,
            "hako · folded groups",
        );
        assert!(
            !scr.rows().iter().any(|r| r.id == "agents.ranma"),
            "a folded group's rows cannot be selected"
        );
    }

    /// Scenes 3, 5a and 6a: the run on the rule above the keys, a word in
    /// the keys' place while ranma reloads, and `esc clear` on the edge
    /// while a filter the user typed stands.
    #[test]
    fn hako_rule_footer_and_clear_are_the_handoff_cell_for_cell() {
        let style = BorderStyle::Rounded;
        let draw = |scr: &Screen| {
            scr.draw(
                60,
                37,
                Rect::new(0, 0, 60, 36),
                &Lines::of(style, None),
                style,
            )
        };

        let mut run = hako(Vec::new());
        run.rule = Some(vec![
            (s("4 running"), Role::Accent),
            (s(" · "), Role::Dim),
            (s("1 queued"), Role::Normal),
        ]);
        run.rule_keys = keys(&[("c/C", "cancel")]);
        let want =
            hako_mock("3 · An update of 3 running; the user installs from Available · 60 cells");
        compare(
            &draw(&run),
            &want,
            0,
            60,
            33..34,
            "hako · the run on the rule",
        );

        let mut reload = hako(Vec::new());
        reload.status = Some((s("reloading"), Role::Dim));
        reload.rule = Some(vec![
            (s("5 done"), Role::Normal),
            (s(" · "), Role::Dim),
            (s("reloading ranma"), Role::Dim),
        ]);
        reload.footer = Some(s("Keys wait a moment for the reload."));
        let want = hako_mock("5a · The run ends and ranma reloads under the screen · 60 cells");
        let g = draw(&reload);
        compare(&g, &want, 0, 60, 0..1, "hako · reloading in the corner");
        compare(
            &g,
            &want,
            0,
            60,
            33..36,
            "hako · the reload's rule and footer",
        );

        let mut filtered = hako(Vec::new());
        filtered.count = Some(s("2 of 34"));
        filtered.query = s("updates").into();
        filtered.typed = true;
        let want = hako_mock("6a · A filter by state: /updates · 60 cells");
        let g = draw(&filtered);
        compare(&g, &want, 0, 60, 1..2, "hako · the typed filter");
        compare(&g, &want, 0, 60, 35..36, "hako · esc clears it");
        filtered.typed = false;
        assert!(
            draw(&filtered).text(0, 60, 35).contains("esc close"),
            "a query the plugin set is not the user's to clear"
        );
    }

    #[test]
    fn enter_folds_a_group_tab_reaches_it_and_a_filter_opens_it() {
        let mut scr = hako(vec![
            group("g:a", "Updates", "1", None, Some(false)),
            plugin("a.ranma", "↑ 1", Role::Accent),
            group("g:b", "Installed", "2", None, Some(true)),
            plugin("b.ranma", "", Role::Normal),
            plugin("c.ranma", "", Role::Normal),
        ]);
        let ids = |scr: &Screen| scr.rows().iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        assert_eq!(
            ids(&scr),
            ["g:a", "a.ranma", "g:b"],
            "Installed starts folded"
        );
        scr.sel = Some(s("a.ranma"));
        press(&mut scr, "tab");
        assert_eq!(
            scr.sel.as_deref(),
            Some("g:b"),
            "tab stops on a folded heading"
        );
        assert_eq!(press(&mut scr, "enter"), Outcome::Stay);
        assert_eq!(ids(&scr), ["g:a", "a.ranma", "g:b", "b.ranma", "c.ranma"]);
        scr.sel = Some(s("a.ranma"));
        press(&mut scr, "up");
        press(&mut scr, "enter");
        assert_eq!(
            ids(&scr),
            ["g:a", "g:b", "b.ranma", "c.ranma"],
            "Updates folded"
        );
        assert_eq!(
            scr.sel.as_deref(),
            Some("g:a"),
            "its heading stays selected"
        );
        assert!(
            scr.foot_keys(scr.selected(), false, true)
                .contains(&(s("enter"), s("open")))
        );
        // A filter opens every fold, and clearing it folds them again.
        scr.query = s("ranma").into();
        assert_eq!(ids(&scr).len(), 5);
        assert!(!scr.is_folded("g:a"));
        scr.query.clear();
        assert!(scr.is_folded("g:a"));
        // The fold outlives new content from the plugin.
        scr.set_body(scr.body.clone());
        assert!(scr.is_folded("g:a"));
    }

    /// A heading that can be selected has its own keys and detail; a
    /// plain heading is a title, as before.
    #[test]
    fn a_selectable_heading_has_keys_of_its_own() {
        let mut head = Row::new("g:up", "Updates");
        head.keys = keys(&[("u", "update these")]);
        let mut scr = hako(vec![
            Block::Heading {
                text: s("Updates"),
                tag: None,
                count: None,
                row: Some(Box::new(head)),
                fold: None,
            },
            plugin("a.ranma", "", Role::Normal),
            head_plain("Other"),
            plugin("b.ranma", "", Role::Normal),
        ]);
        scr.sel = Some(s("g:up"));
        assert_eq!(press(&mut scr, "u"), Outcome::Key(s("u"), Some(s("g:up"))));
        assert_eq!(
            press(&mut scr, "enter"),
            Outcome::Stay,
            "enter on a heading that does not fold is the plugin's, which binds none"
        );
        let ids: Vec<String> = scr.rows().iter().map(|r| r.id.clone()).collect();
        assert_eq!(
            ids,
            ["g:up", "a.ranma", "b.ranma"],
            "a plain heading is not selectable"
        );
    }

    fn head_plain(t: &str) -> Block {
        head(t, None)
    }

    fn chord(scr: &mut Screen, code: KeyCode, m: KeyModifiers) -> Outcome {
        scr.key(&KeyEvent::new(code, m))
    }

    /// The character under the caret as drawn at 80×24, and its row.
    fn drawn_caret(scr: &Screen) -> Option<(String, char)> {
        let g = scr.draw(
            80,
            24,
            Rect::new(0, 0, 80, 23),
            &Lines::of(BorderStyle::Rounded, None),
            BorderStyle::Rounded,
        );
        (0..24).find_map(|y| {
            (0..80).find_map(|x| {
                let c = g.get(x, y)?;
                (c.bg == Paint::Role("toast_fg")).then(|| (g.text(0, 80, y), c.ch))
            })
        })
    }

    #[test]
    fn an_asks_line_has_a_caret_and_the_asks_own_keys_win() {
        let line = |keys: &[&str]| Ask {
            blocks: Vec::new(),
            keys: keys
                .iter()
                .map(|k| (s(k), s("do it"), Role::Normal))
                .collect(),
            input: Some((s("+"), "ownr/repo".into())),
        };
        let mut scr = hako(vec![plugin("a.ranma", "", Role::Normal)]);
        scr.ask = Some(line(&["ctrl+e"]));
        chord(&mut scr, KeyCode::Char('a'), KeyModifiers::CONTROL);
        chord(&mut scr, KeyCode::Char('f'), KeyModifiers::ALT);
        chord(&mut scr, KeyCode::Left, KeyModifiers::NONE);
        press(&mut scr, "e");
        let text = |scr: &Screen| scr.ask.as_ref().unwrap().input.clone().unwrap().1;
        assert_eq!((text(&scr).as_str(), text(&scr).caret()), ("owner/repo", 4));
        let (row, under) = drawn_caret(&scr).unwrap();
        assert_eq!(under, 'r', "the caret is on the letter after it");
        assert!(row.contains("+ owner/repo"), "{row}");
        // A paste goes in at the caret.
        scr.paste("\u{2010}x\nnot this");
        assert_eq!(text(&scr), "owne\u{2010}xr/repo");
        // ctrl+e is the ask's here: it answers, with the line.
        match chord(&mut scr, KeyCode::Char('e'), KeyModifiers::CONTROL) {
            Outcome::Ask(k, t, _) => {
                assert_eq!(
                    (k.as_str(), t.as_deref()),
                    ("ctrl+e", Some("owne\u{2010}xr/repo"))
                )
            }
            o => panic!("{o:?}"),
        }
        // Without it, ctrl+e is the end of the line, and ctrl+w a word back.
        scr.ask = Some(line(&["y"]));
        chord(&mut scr, KeyCode::Home, KeyModifiers::NONE);
        chord(&mut scr, KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert_eq!(text(&scr).caret(), 9);
        chord(&mut scr, KeyCode::Delete, KeyModifiers::NONE);
        chord(&mut scr, KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(text(&scr), "");
        assert!(scr.ask.is_some(), "editing keys do not answer");
    }

    #[test]
    fn the_filter_has_a_caret_and_home_end_stay_the_lists() {
        let mut scr = hako(vec![
            plugin("alpha.ranma", "", Role::Normal),
            plugin("beta.ranma", "", Role::Normal),
        ]);
        press(&mut scr, "/");
        press(&mut scr, "a");
        press(&mut scr, "p");
        press(&mut scr, "left");
        press(&mut scr, "l");
        assert_eq!((scr.query.as_str(), scr.query.caret()), ("alp", 2));
        let (_, under) = drawn_caret(&scr).unwrap();
        assert_eq!(under, 'p');
        // Home is still the list's.
        press(&mut scr, "home");
        assert_eq!(scr.query.caret(), 2);
        chord(&mut scr, KeyCode::Char('e'), KeyModifiers::CONTROL);
        // The plugin answers this filter: a paste asks it again.
        assert_eq!(scr.paste("ha"), Outcome::Query(s("alpha")));
        assert_eq!(scr.query, "alpha");
        assert!(scr.typed);
        // Moving the caret is not a change of the filter.
        let before = scr.query.clone();
        press(&mut scr, "left");
        assert_eq!(scr.query.as_str(), before.as_str());
        chord(&mut scr, KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(scr.query, "a");
        // Not filtering, a paste is not text for anything.
        press(&mut scr, "enter");
        assert_eq!(scr.paste("zz"), Outcome::Stay);
        assert_eq!(scr.query, "a");
    }

    #[test]
    fn esc_clears_a_typed_filter_then_closes_and_ctrl_u_clears_the_line() {
        let mut scr = hako(vec![plugin("a.ranma", "", Role::Normal)]);
        press(&mut scr, "/");
        for c in ["f", "o"] {
            press(&mut scr, c);
        }
        assert_eq!(scr.query, "fo");
        scr.key(&KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(scr.query, "", "ctrl+u clears the line");
        press(&mut scr, "x");
        press(&mut scr, "enter");
        assert_eq!(scr.query, "x");
        assert_eq!(
            press(&mut scr, "esc"),
            Outcome::Query(s("")),
            "the first esc clears"
        );
        assert_eq!(press(&mut scr, "esc"), Outcome::Close, "the second closes");
        let mut preset = hako(vec![plugin("a.ranma", "", Role::Normal)]);
        preset.query = s("panic").into();
        assert_eq!(
            press(&mut preset, "esc"),
            Outcome::Close,
            "a plugin's query is not cleared"
        );
    }

    /// Kept over a reload: keys wait for the new Lua, esc still closes, and
    /// the new description takes over where the user was.
    #[test]
    fn a_kept_screen_waits_then_is_taken_over_where_the_user_was() {
        let mut old = hako(vec![
            group("g:a", "Updates", "1", None, Some(false)),
            plugin("a.ranma", "↑ 1", Role::Accent),
            plugin("b.ranma", "↑ 2", Role::Accent),
        ]);
        old.sel = Some(s("b.ranma"));
        old.query = s("ranma").into();
        old.typed = true;
        old.folds.insert(s("g:a"), true);
        old.adopting = true;
        assert_eq!(press(&mut old, "u"), Outcome::Stay, "keys wait");
        assert_eq!(press(&mut old, "esc"), Outcome::Close);
        let mut new = hako(vec![
            group("g:a", "Updates", "1", None, Some(false)),
            plugin("a.ranma", "✓ +1", Role::Normal),
            plugin("b.ranma", "✓ +2", Role::Normal),
        ]);
        new.status = Some((s("✓ 2 done"), Role::Normal));
        old.adopt(new);
        assert!(!old.adopting);
        assert_eq!(old.sel.as_deref(), Some("b.ranma"));
        assert_eq!(old.query, "ranma");
        assert!(old.typed);
        assert_eq!(old.folds.get("g:a"), Some(&true));
        assert_eq!(old.status, Some((s("✓ 2 done"), Role::Normal)));
        assert!(matches!(
            old.selected().and_then(|r| r.value.clone()),
            Some(Value::Text(t, _)) if t == "✓ +2"
        ));
    }
}
