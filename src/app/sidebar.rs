//! The bar on the left or right, from the app's state: its modules as the
//! blocks `crate::sidebar` stacks, and the one list of placed pieces that
//! drawing, clicks and hover read, whichever edge the bar is on (card c525).

use super::*;
use crate::chrome::Side;
use crate::config::TitleEntry;
use crate::sidebar::{Arrow, Block, Body, Look, Row, gather, lay_out};
use crate::theme::{BarEdge, BorderStyle, Edge, Join, RoleDef, Side as Part, SideShape};

impl App {
    /// The edge the bar is on now: the bottom for a side bar the screen has
    /// no room for, and for one drawn over the panes (a nested ranma's).
    pub fn bar_side(&self) -> Option<Side> {
        if self.bar_yielded() {
            return match self.config.theme.bar.position {
                BarPosition::Hidden => None,
                BarPosition::Top => Some(Side::Top),
                _ => Some(Side::Bottom),
            };
        }
        self.chrome().bar_side
    }

    /// The bar, while it is a column down the left or right.
    pub fn bar_column(&self) -> Option<Rect> {
        self.bar_side().filter(|s| s.is_column())?;
        self.bar_rect()
    }

    /// The columns it keeps from the panes: a rail's, open or not.
    fn closed_column(&self) -> Option<Rect> {
        self.bar_side().filter(|s| s.is_column())?;
        self.chrome().bar
    }

    /// The screen's columns beside a side bar; the whole screen with the bar
    /// anywhere else. What floats over the panes stays off the bar with it.
    pub fn beside_bar(&self) -> Rect {
        let s = self.screen;
        match self.closed_column() {
            Some(b) if b.x == s.x => Rect::new(b.right(), s.y, s.right() - b.right(), s.h),
            Some(b) => Rect::new(s.x, s.y, b.x - s.x, s.h),
            None => s,
        }
    }

    /// The screen less the bar: where the settings panel, plugin screens and
    /// tooltips may go.
    pub fn off_bar(&self) -> Rect {
        let a = self.beside_bar();
        match self.bar_rect() {
            Some(b) if self.closed_column().is_none() => {
                let top = u16::from(b.y == 0);
                Rect::new(a.x, top, a.w, a.h.saturating_sub(1))
            }
            _ => a,
        }
    }

    /// The bar's pieces and where they go within `bar`, its rectangle.
    pub fn bar_cells(&self, bar: Rect) -> Vec<(u16, u16, Piece)> {
        if self.bar_column().is_some() {
            return self.side_pieces(bar.w, bar.h);
        }
        // A large bar is three rows, its text on the middle one.
        self.bar_pieces(bar.w)
            .into_iter()
            .map(|(x, p)| (x, bar.h / 2, p))
            .collect()
    }

    /// The bar's piece at a cell of the screen. Every row of a large bar is
    /// its one line's.
    pub(super) fn bar_piece_at(&self, x: u16, y: u16) -> Option<Piece> {
        use unicode_width::UnicodeWidthStr;
        let bar = self.bar_rect().filter(|b| b.contains(x, y))?;
        let column = self.bar_column().is_some();
        let (x, y) = (x - bar.x, y - bar.y);
        self.bar_cells(bar)
            .into_iter()
            .find(|(px, py, p)| (!column || *py == y) && x >= *px && x < px + p.text.width() as u16)
            .map(|(_, _, p)| p)
    }

    fn side_pieces(&self, width: u16, rows: u16) -> Vec<(u16, u16, Piece)> {
        let theme = &self.config.theme.bar;
        let look = Look {
            width,
            rows,
            right: self.bar_side() == Some(Side::Right),
            title_lines: theme.side_title_lines.into(),
        };
        let bar = &self.config.bar;
        let message = self
            .bar_message()
            .filter(|_| !bar.all().any(|n| n == "message"));
        let middle = match message {
            Some(m) => vec![Block {
                body: Body::Wrap(self.message_piece(m)),
                priority: None,
            }],
            None => self.side_blocks(&bar.center, Part::Center, &look),
        };
        let open = self.bar_is_open();
        let mut out = if self.chrome().rail && !open {
            self.rail_pieces(width, rows)
        } else {
            lay_out(
                [
                    self.side_blocks(&bar.left, Part::Left, &look),
                    middle,
                    self.side_blocks(&bar.right, Part::Right, &look),
                ],
                &look,
            )
        };
        // The gutter: the mode from top to bottom while there is one, else
        // the rule that stands for the border the panes do not have.
        let mode = bar.all().any(|n| n == "mode")
            && self.segment("mode").iter().any(|p| p.style == Style::Mode);
        let gutter = if mode {
            Some(Piece::new(" ", Style::Mode))
        } else if open || self.side_rule(look.right) {
            Some(Piece::new("│", Style::Edge))
        } else {
            None
        };
        if let Some(p) = gutter {
            out.extend((0..rows).map(|y| (look.gutter(), y, p.clone())));
        }
        out
    }

    /// Whether a rule stands between the bar and the panes.
    fn side_rule(&self, right: bool) -> bool {
        let border = &self.config.theme.border;
        let facing = if right { Edge::Right } else { Edge::Left };
        match self.config.theme.bar.edge {
            BarEdge::Rule => true,
            BarEdge::None => false,
            BarEdge::Auto => {
                border.style == BorderStyle::None || !border.edges(false).contains(&facing)
            }
        }
    }

    fn side_blocks(&self, entries: &[TitleEntry], part: Part, look: &Look) -> Vec<Block> {
        let shape = self.config.theme.bar.shape(part);
        let priority = |n: &str| self.config.module_fits.get(n).and_then(|f| f.priority);
        entries
            .iter()
            .map(|e| match e {
                TitleEntry::Piece(n) => Block {
                    body: self.side_module(n, &shape, look),
                    // A rule goes with its neighbours, never on its own.
                    priority: priority(n).filter(|_| n != bar::RULE),
                },
                TitleEntry::Group {
                    pieces,
                    style,
                    priority,
                } => {
                    let role = style.as_deref().and_then(|s| self.role_named(s));
                    let sep = &self.config.theme.bar.group_separator;
                    let sep = (!sep.is_empty()).then(|| {
                        let own = role.and_then(|r| r.separator);
                        Piece::new(sep.clone(), Style::GroupSep(own))
                    });
                    let members = pieces
                        .iter()
                        .filter(|n| *n != bar::RULE)
                        .map(|n| self.side_segment(n, role, look))
                        .collect();
                    // One pill a line, its caps and padding off the room.
                    let blank = vec![Piece::new("x", Style::Normal)];
                    let (pill, arrow) = self.side_pill(blank, role, &shape);
                    let caps = bar::width(&pill) - 1 + usize::from(arrow.is_some());
                    let room = look.room().saturating_sub(caps);
                    Block {
                        body: Body::Lines(
                            gather(members, sep.as_ref(), room)
                                .into_iter()
                                .map(|l| self.side_pill(l, role, &shape))
                                .collect(),
                        ),
                        priority: *priority,
                    }
                }
            })
            .collect()
    }

    fn side_module(&self, name: &str, shape: &SideShape, look: &Look) -> Body {
        match name {
            bar::RULE => Body::Rule(Style::Separator),
            "workspaces" => Body::Rows(self.side_workspaces(false)),
            "pane_strip" => Body::Rows(self.side_panes()),
            "title" | "message" => {
                let mut s = self.named_segment(name, self.segment(name));
                match (s.pop(), s.is_empty()) {
                    (Some(p), true) => Body::Wrap(p),
                    _ => Body::Text(Vec::new(), None),
                }
            }
            _ => {
                let role = self.module_role(name);
                let s = self.side_segment(name, role, look);
                let s = bar::rounded(s, &shape.chip_left, &shape.chip_right);
                let (s, arrow) = self.side_pill(s, role, shape);
                Body::Text(s, arrow)
            }
        }
    }

    /// A module's text as a pill, as the row draws one, and the arrow that
    /// follows it where the theme's pills abut.
    fn side_pill(
        &self,
        s: Segment,
        role: Option<RoleDef>,
        shape: &SideShape,
    ) -> (Segment, Option<Arrow>) {
        if bar::width(&s) == 0 {
            return (Vec::new(), None);
        }
        let mut s = stand(s, role, shape, false);
        let ground = self.ground_of(&s);
        // With no ground there is nothing for an arrow to be drawn in.
        let arrow = (shape.join == Join::Arrows && ground.is_some()).then(|| Arrow {
            glyph: "\u{e0b0}".into(),
            ground,
        });
        if arrow.is_some() {
            for p in s.iter_mut().filter(|p| p.boxed && p.text.trim().is_empty()) {
                p.ground = ground;
            }
        }
        (s, arrow)
    }

    /// A module's text as the row has it: held to its widths (a share is of
    /// the line here), in its role's colours, hover and all.
    fn side_segment(&self, name: &str, role: Option<RoleDef>, look: &Look) -> Segment {
        let mut s = self.named_segment(name, self.fitted_segment(name, look.room() as u16));
        // Its icon goes before its text, on a sidebar as on a rail.
        if bar::width(&s) > 0
            && let Some(icon) = self.module_icon(name)
            && let Some(first) = s.first().cloned()
            && !piece_starts(&s, icon)
        {
            s.insert(
                0,
                Piece {
                    text: format!("{icon} "),
                    // Dim, unless its ground has a text colour of its own.
                    style: match role {
                        Some(r) if r.bg.is_some() && r.fg.is_some() => Style::Normal,
                        _ => Style::Dim,
                    },
                    ..first
                },
            );
        }
        // The blanks round a row's chips are the row's: a line starts at its
        // text. A chip filled with its own ground keeps them.
        if let Some(p) = s.first_mut()
            && p.style != Style::Mode
        {
            p.text = p.text.trim_start().to_string();
        }
        s
    }

    /// A line a workspace: its mark, number, program's icon and name, or on
    /// a `rail` all of that but the name.
    pub(super) fn side_workspaces(&self, rail: bool) -> Vec<Row> {
        let icons = !self.config.theme.icons.is_empty();
        let nested = self.config.workspaces_nested;
        let all = nested == crate::config::NestedWorkspaces::All;
        let opens =
            |on_path: bool| nested != crate::config::NestedWorkspaces::Off && (on_path || all);
        let session = |r: &crate::nestbar::Report, name: Option<String>| match r.sessions {
            0 | 1 => name,
            _ => Some(format!("{}:{}", name.unwrap_or_default(), r.session)),
        };
        let mut rows: Vec<Row> = self
            .workspace_list()
            .into_iter()
            .flat_map(|(n, current, occupied, urgent, activity, name)| {
                let current = current && !self.scratch_shown;
                let (style, mark) = match () {
                    _ if current => (Style::WsActive, ' '),
                    _ if urgent => (Style::WsUrgent, '!'),
                    _ if activity => (Style::WsActivity, '•'),
                    _ if occupied => (Style::WsOccupied, ' '),
                    _ => (Style::WsEmpty, ' '),
                };
                let program = self
                    .workspaces
                    .get(&n)
                    .and_then(|w| w.focused)
                    .and_then(|id| self.programs.get(&id));
                let icon = self
                    .config
                    .theme
                    .icon(program.map(String::as_str))
                    .filter(|_| occupied || current);
                let inner = self
                    .workspaces
                    .get(&n)
                    .and_then(|w| w.focused)
                    .and_then(|f| self.report_of(f))
                    .filter(|_| opens(current));
                let name = match inner {
                    Some(r) => session(r, name),
                    None => name,
                };
                let holder = self.side_workspace(
                    (n, mark, n.to_string()),
                    icons.then_some(icon),
                    name.filter(|_| !rail),
                    (self.holder_in_use(n).filter(|_| inner.is_none()), rail),
                    style,
                );
                std::iter::once(holder)
                    .chain(inner.map_or(Vec::new(), |r| self.side_tree(r, n, current, rail)))
            })
            .collect();
        let (has, shown) = self.scratch_state();
        if has {
            let style = if shown {
                Style::WsActive
            } else {
                Style::WsOccupied
            };
            let inner = self
                .scratch
                .focused
                .and_then(|f| self.report_of(f))
                .filter(|_| opens(shown));
            let name = Some("scratchpad".to_string());
            let name = match inner {
                Some(r) => session(r, name),
                None => name,
            };
            rows.push(self.side_workspace(
                (SCRATCHPAD, ' ', "S".into()),
                icons.then_some(None),
                name.filter(|_| !rail),
                (self.scratch_in_use().filter(|_| inner.is_none()), rail),
                style,
            ));
            if let Some(r) = inner {
                rows.extend(self.side_tree(r, SCRATCHPAD, shown, rail));
            }
        }
        rows
    }

    /// The workspaces of the ranma in workspace `n`, as a tree under it. A
    /// rail has room to indent once: a ranma deeper in is its holder's count.
    fn side_tree(&self, r: &crate::nestbar::Report, n: u8, on_path: bool, rail: bool) -> Vec<Row> {
        let theme = &self.config.theme;
        let all = self.config.workspaces_nested == crate::config::NestedWorkspaces::All;
        let deepest = if rail { 1 } else { usize::MAX };
        let tree = crate::nestbar::tree(r, &[n], on_path, all, deepest);
        let many = tree.len();
        tree.into_iter()
            .enumerate()
            .map(|(i, t)| {
                let piece = |text: String, style: Style| Piece {
                    click: t.click,
                    module: Some("workspaces".into()),
                    ..Piece::new(text, style)
                };
                let icon =
                    (!theme.icons.is_empty()).then(|| theme.icon(t.name.as_deref()).unwrap_or(" "));
                let turn = if t.last { "╰" } else { "├" };
                let mut pieces = if rail {
                    // The line gives way to the mark: there is one column.
                    let first = match t.mark {
                        ' ' => piece(turn.into(), Style::Separator),
                        m => piece(m.into(), t.style),
                    };
                    let icon = icon.map_or(String::new(), |i| format!(" {i}"));
                    vec![first, piece(format!("{}{icon}", t.label), t.style)]
                } else {
                    let trunk: String = t
                        .trunk
                        .iter()
                        .map(|on| if *on { "│ " } else { "  " })
                        .collect();
                    let icon = icon.map_or(String::new(), |i| {
                        use unicode_width::UnicodeWidthStr;
                        format!(" {i}{}", " ".repeat(2usize.saturating_sub(i.width())))
                    });
                    let name = t.name.clone().unwrap_or_default();
                    let gap = if icon.is_empty() { " " } else { "" };
                    let text = format!("{}{icon}{gap}{name}", t.label);
                    vec![
                        piece(t.mark.into(), t.style),
                        piece(format!("{trunk}{turn} "), Style::Separator),
                        piece(text.trim_end().to_string(), t.style),
                    ]
                };
                if let Some(k) = t.count {
                    let text = if rail { raised(k) } else { format!(" [{k}]") };
                    pieces.push(piece(text, Style::Dim));
                }
                // With no line to themselves, in the row's brackets.
                let (l, e) = (
                    if i == 0 { "[" } else { "" },
                    if i + 1 == many { "] " } else { " " },
                );
                Row {
                    pieces,
                    short: piece(format!("{l}{}{e}", t.label), t.style),
                    filled: false,
                    folds: !on_path,
                }
            })
            .collect()
    }

    /// `icon` is `None` with no icons in the theme at all, so that names
    /// line up whether or not each workspace has one.
    fn side_workspace(
        &self,
        (n, mark, label): (u8, char, String),
        icon: Option<Option<&str>>,
        name: Option<String>,
        (holds, rail): (Option<usize>, bool),
        style: Style,
    ) -> Row {
        use unicode_width::UnicodeWidthStr;
        let hover = self.bar_hover == Some(BarHover::Workspace(n));
        let piece = |text: String, style| Piece {
            hover,
            module: Some("workspaces".into()),
            ..Piece::new(text, style).on_click(Click::Workspace(n))
        };
        let mut text = format!("{mark}{label}");
        if let Some(icon) = icon {
            let icon = icon.unwrap_or(" ");
            // No air before the next column on a rail: there is none.
            let pad = if rail { 1 } else { 2usize };
            text = format!(
                "{text} {icon}{}",
                " ".repeat(pad.saturating_sub(icon.width()))
            );
        } else {
            text.push(' ');
        }
        text.push_str(&name.unwrap_or_default());
        let filled = style == Style::WsActive;
        let mut pieces = vec![piece(text.trim_end().to_string(), style)];
        if let Some(k) = holds {
            // On the current one's ground a dim count would be a hole in it.
            let st = if filled { style } else { Style::Dim };
            let count = match (rail, icon.is_some()) {
                (false, _) => format!(" [{k}]"),
                (true, true) => raised(k),
                (true, false) => format!(" ⧉{}", raised(k)),
            };
            pieces.push(piece(count, st));
        }
        Row {
            pieces,
            short: piece(format!("{mark}{label} "), style),
            filled,
            folds: false,
        }
    }

    /// `pane_strip`: a line a pane.
    fn side_panes(&self) -> Vec<Row> {
        self.segment("pane_strip")
            .into_iter()
            .filter(|p| !p.text.trim().is_empty())
            .map(|p| Row {
                short: p.clone(),
                filled: p.style == Style::TabActive,
                folds: false,
                pieces: vec![p],
            })
            .collect()
    }
}

/// A count as a raised digit: one cell beside a glyph.
fn raised(n: usize) -> String {
    ["⁰", "¹", "²", "³", "⁴", "⁵", "⁶", "⁷", "⁸", "⁹"]
        .get(n)
        .unwrap_or(&"⁺")
        .to_string()
}

/// Whether the text already begins with its icon: a plugin's that draws one.
fn piece_starts(s: &[Piece], icon: &str) -> bool {
    s.iter()
        .find(|p| !p.text.trim().is_empty())
        .is_some_and(|p| p.text.trim_start().starts_with(icon))
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::{Terminal, backend::TestBackend};

    /// A 120x35 app with the bar on `side` and `more` config.
    fn side_app(side: BarPosition, more: &str) -> App {
        let (a, events) = side_app_with(side, more);
        // The receiver goes with the test's panes, which live as long.
        std::mem::forget(events);
        a
    }

    fn side_app_with(side: BarPosition, more: &str) -> (App, std::sync::mpsc::Receiver<AppEvent>) {
        let src = format!(
            r#"
            ranma.bar {{
              left = {{ "mode", "session", "workspaces" }},
              center = {{ "title" }},
              right = {{ "one", "two", "clock" }},
            }}
            ranma.module("one", {{ interval = 60, render = function() return "one 1" end }})
            ranma.module("two", {{ interval = 60, render = function() return "two 2" end }})
            ranma.module("clock", {{ interval = 60, render = function() return "10:45" end }})
            {more}
            "#
        );
        let (mut a, events) = app(Some(&src));
        a.config.theme.bar.position = side;
        a.config.theme.bar.side_form = crate::theme::SideForm::Sidebar;
        size(&mut a, 120, 35);
        for m in ["one", "two", "clock"] {
            a.run_module(m);
        }
        (a, events)
    }

    fn size(a: &mut App, w: u16, h: u16) {
        a.handle(AppEvent::Input(Event::Resize(w, h)));
    }

    fn drawn(a: &App) -> Vec<String> {
        let (w, h) = (a.screen.w, a.screen.h);
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| {
            crate::render::draw(f, a);
        })
        .unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    fn press(a: &mut App, x: u16, y: u16) {
        a.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
    }

    #[test]
    fn the_bar_is_a_column_and_the_panes_stand_beside_it() {
        let mut a = side_app(BarPosition::Left, "");
        open(&mut a, "sleep 60");
        assert_eq!(a.bar_rect(), Some(Rect::new(0, 0, 24, 35)));
        assert_eq!(a.frame().views[0].outer, Rect::new(24, 0, 96, 35));
        let g = drawn(&a);
        assert!(g[0].starts_with(" 1 "), "{}", g[0]);
        assert!(g[33].starts_with(" one 1      two 2 "), "{}", g[33]);
        assert!(g[34].starts_with(" 10:45 "), "{}", g[34]);

        let mut a = side_app(BarPosition::Right, "");
        open(&mut a, "sleep 60");
        assert_eq!(a.bar_rect(), Some(Rect::new(96, 0, 24, 35)));
        assert_eq!(a.frame().views[0].outer, Rect::new(0, 0, 96, 35));
    }

    #[test]
    fn a_small_terminal_has_the_bar_at_the_bottom() {
        let mut a = side_app(BarPosition::Left, "");
        size(&mut a, 65, 24);
        assert_eq!(a.bar_side(), Some(Side::Bottom));
        assert_eq!(a.bar_rect(), Some(Rect::new(0, 23, 65, 1)));
        assert_eq!(a.beside_bar(), a.screen);
        size(&mut a, 120, 35);
        assert_eq!(a.bar_side(), Some(Side::Left));
    }

    #[test]
    fn a_click_goes_to_what_is_on_that_line() {
        let mut a = side_app(
            BarPosition::Left,
            r#"ranma.module("workspaces", { show = 3 })"#,
        );
        // Anywhere on a workspace's own text.
        press(&mut a, 1, 2);
        assert_eq!(a.current, 3);
        press(&mut a, 1, 0);
        assert_eq!(a.current, 1);
        // A blank of the column is the bar's, and does nothing.
        press(&mut a, 5, 20);
        assert_eq!(a.current, 1);
        // The current one's line is its own to the gutter.
        let p = a.bar_piece_at(20, 0).unwrap();
        assert_eq!(p.click, Some(Click::Workspace(1)));
        assert!(a.bar_piece_at(23, 0).is_none(), "the gutter");
    }

    #[test]
    fn hover_marks_the_module_under_the_pointer() {
        let mut a = side_app(
            BarPosition::Left,
            r#"ranma.module("two", { interval = 60, hover_style = "urgent",
                 render = function() return "two 2" end })"#,
        );
        a.run_module("two");
        a.track_bar_hover(13, 33);
        assert_eq!(a.bar_hover, Some(BarHover::Module("two".into())));
        assert_eq!(a.bar_piece_at(13, 33).unwrap().style, Style::Urgent);
        a.track_bar_hover(13, 34);
        assert_eq!(a.bar_hover, None);
    }

    #[test]
    fn a_message_takes_the_middle_and_wraps() {
        let mut a = side_app(BarPosition::Left, "");
        a.status = Some("copied a long line of text to the clipboard".into());
        let g = drawn(&a);
        let at = g.iter().position(|l| l.contains("copied")).unwrap();
        assert!((14..=18).contains(&at), "row {at}");
        assert!(g[at].starts_with(" copied a long line of "));
        assert!(g[at + 1].starts_with(" text to the clipboard"));
    }

    #[test]
    fn a_mode_fills_the_gutter_from_top_to_bottom() {
        let mut a = side_app(BarPosition::Right, "");
        let stripe = |a: &App| {
            a.bar_cells(a.bar_rect().unwrap())
                .iter()
                .filter(|(x, _, p)| *x == 0 && p.style == Style::Mode)
                .count()
        };
        assert_eq!(stripe(&a), 0);
        a.mode = Mode::Wm;
        assert_eq!(stripe(&a), 35);
        assert!(drawn(&a)[0].contains(" WM "));
    }

    #[test]
    fn a_rule_stands_in_for_borders_the_panes_do_not_have() {
        let rule = |a: &App| {
            a.bar_cells(a.bar_rect().unwrap())
                .iter()
                .filter(|(_, _, p)| p.style == Style::Edge)
                .count()
        };
        let mut a = side_app(BarPosition::Left, "");
        assert_eq!(rule(&a), 0);
        a.config.theme.border.style = BorderStyle::None;
        assert_eq!(rule(&a), 35);
        a.config.theme.bar.edge = BarEdge::None;
        assert_eq!(rule(&a), 0);
        a.config.theme.border.edges = vec![Edge::Top];
        a.config.theme.bar.edge = BarEdge::Auto;
        a.config.theme.border.style = BorderStyle::Plain;
        assert_eq!(rule(&a), 35);
    }

    /// Toasts, the settings panel and the key hint stay off the column.
    #[test]
    fn what_floats_stays_beside_the_column() {
        for side in [BarPosition::Left, BarPosition::Right] {
            let mut a = side_app(side, "");
            let bar = a.bar_rect().unwrap();
            let free = a.beside_bar();
            assert_eq!((free.w, a.off_bar()), (96, free));
            a.toast("hello", crate::toast::Level::Normal, None);
            for (_, r, _) in a.toast_layout() {
                assert!(
                    r.x >= free.x && r.right() <= free.right(),
                    "{side:?}: {r:?}"
                );
            }
            let before: Vec<String> = drawn(&a);
            a.open_settings();
            let (x, _, w, _) = a.slot_rect().unwrap();
            assert!(x >= free.x && x + w <= free.right(), "{side:?}");
            let after = drawn(&a);
            let col = |g: &[String], y: usize| -> String {
                g[y].chars().skip(bar.x as usize + 1).take(22).collect()
            };
            assert_eq!(col(&before, 34), col(&after, 34), "{side:?}");
        }
    }

    #[test]
    fn the_key_hint_hangs_from_the_bars_top() {
        let mut a = side_app(BarPosition::Left, "");
        a.enter_wm("ctrl+space".parse().unwrap());
        a.hint_on = true;
        let g = drawn(&a);
        assert_eq!(g[0].chars().nth(24), Some('╭'), "{}", g[0]);
    }

    #[test]
    fn groups_and_the_panes_of_a_strip_keep_their_lines() {
        let mut a = side_app(
            BarPosition::Left,
            r#"ranma.bar { left = { "pane_strip" }, center = {},
                 right = { "clock", { "one", "two" }, "separator", "panes" } }"#,
        );
        open(&mut a, "sleep 60");
        open(&mut a, "sleep 60");
        let g = drawn(&a);
        assert!(g[0].contains("shell") && g[1].contains("shell"), "{g:?}");
        assert!(g[31].starts_with(" 10:45"), "{}", g[31]);
        assert!(
            g[32].starts_with(" one 1 two 2") || g[32].starts_with(" one 1"),
            "{}",
            g[32]
        );
        assert!(g[33].starts_with(" ────"), "{}", g[33]);
        assert!(g[34].starts_with(" 2 "), "{}", g[34]);
    }

    /// A sidebar whose workspace 4 holds a ranma (`vps`), focus in it.
    fn nested(form: crate::theme::SideForm, more: &str) -> (App, PaneId) {
        let (mut a, events) = side_app_with(BarPosition::Left, more);
        a.config.theme.bar.side_form = form;
        a.run_action("workspace 4".parse().unwrap());
        // Its title says a ranma runs there.
        let say = format!(
            "printf '\\033]2;{}inner\\007'; sleep 60",
            crate::pane::NESTED_MARKER
        );
        let id = open(&mut a, &say);
        let end = Instant::now() + Duration::from_secs(5);
        while !a.panes[&id].hosts_ranma() && Instant::now() < end {
            if let Ok(e) = events.recv_timeout(Duration::from_millis(50)) {
                a.handle(e);
            }
        }
        std::mem::forget(events);
        a.programs.insert(id, "vps".into());
        let r = crate::nestbar::Report::parse(&format!(
            r#"{{"v":{},"session":"main","sessions":2,"current":1,"scratch":true,"ws":[
                {{"n":1,"name":"nvim","occ":true}},
                {{"n":2,"name":"logs","occ":true,"urgent":true}}]}}"#,
            crate::nestbar::PROTOCOL
        ))
        .unwrap();
        a.reports.insert(id, r);
        (a, id)
    }

    fn left(a: &App, w: usize) -> Vec<String> {
        drawn(a)
            .iter()
            .map(|l| l.chars().take(w).collect::<String>().trim_end().to_string())
            .collect()
    }

    #[test]
    fn a_ranma_inside_hangs_under_its_holder() {
        let (a, _) = nested(crate::theme::SideForm::Sidebar, "");
        let g = left(&a, 23);
        assert_eq!(
            &g[..6],
            [" ⧉", "", " 4 vps:main", " ├ 1 nvim", "!├ 2 logs", " ╰ S"],
            "{g:?}"
        );
        // A click on one goes into that ranma.
        let p = a.bar_piece_at(5, 4).unwrap();
        assert!(
            matches!(p.click, Some(Click::Nested { holder: 4, depth: 1, path }) if path[0] == 2)
        );
        // A rail: the mark in the line's place, no names.
        let (a, _) = nested(crate::theme::SideForm::Rail, "");
        assert_eq!(&left(&a, 5)[1..5], [" 4", "├1", "!2", "╰S"]);
        // Elsewhere, the holder says how many; off, nothing.
        let (mut a, _) = nested(crate::theme::SideForm::Sidebar, "");
        a.run_action("workspace 1".parse().unwrap());
        let g = left(&a, 23);
        assert!(g[1].ends_with("[2]") && g[2].is_empty(), "{g:?}");
        let off = r#"ranma.module("workspaces", { nested = "off" })"#;
        let (a, _) = nested(crate::theme::SideForm::Sidebar, off);
        assert_eq!(&left(&a, 23)[2..4], [" 4 vps", ""]);
    }

    /// All of them open: those off the path are the first to fold.
    #[test]
    fn every_ranma_inside_may_be_open() {
        let (mut a, _) = nested(
            crate::theme::SideForm::Sidebar,
            r#"ranma.module("workspaces", { nested = "all" })"#,
        );
        a.run_action("workspace 1".parse().unwrap());
        assert_eq!(left(&a, 23)[2], " ├ 1 nvim");
        let rows = a.side_workspaces(false);
        assert_eq!(
            rows.iter().map(|r| r.folds).collect::<Vec<_>>(),
            [false, false, true, true, true]
        );
        let short: String = rows.iter().map(|r| r.short.text.clone()).collect();
        assert_eq!(short, " 1  4 [1 2 S] ");
    }

    /// The inner's look is lent; where the bar is and its width are not, or
    /// focus moving into a pane would resize it.
    #[test]
    fn a_lent_bar_keeps_this_ones_side_and_width() {
        let (mut a, _) = nested(
            crate::theme::SideForm::Sidebar,
            r#"ranma.set { nested_bar = "inner" }"#,
        );
        // The inner's own bar: on the other side, and wider.
        let (inner, _e) = app(Some("ranma.bar { right = {} }"));
        let mut bar = inner.own_report().bar.unwrap();
        let look = bar.look.as_mut().unwrap();
        look["bar"]["position"] = "right".into();
        look["bar"]["sidebar_width"] = 40.into();
        look["bar"]["separator"] = "~".into();
        let id = a.focused().unwrap();
        a.reports.get_mut(&id).unwrap().bar = Some(bar);
        let before = a.bar_rect();
        a.follow_inner_bar();
        assert!(a.config.bar.right.is_empty(), "lent");
        assert_eq!(a.config.theme.bar.separator, "~", "and its look");
        assert_eq!(a.bar_rect(), before);
    }

    /// The label of a ranma beside the focus is at the bar's end of the
    /// border.
    #[test]
    fn an_unfocused_ranmas_label_is_at_the_bars_end() {
        for (side, at_left) in [(BarPosition::Left, true), (BarPosition::Right, false)] {
            let (mut a, id) = nested(crate::theme::SideForm::Sidebar, "");
            a.config.theme.bar.position = side;
            open(&mut a, "sleep 60");
            let frame = a.frame();
            let pane = frame.views.iter().find(|v| v.id == id).unwrap().outer;
            let labels = a.nest_labels(&frame);
            let l = &labels[0];
            assert_eq!(l.y, pane.bottom() - 1);
            let end = l.x + bar::width(&l.pieces) as u16;
            let (before, after) = (l.x - pane.x, pane.right() - end);
            assert_eq!(before < after, at_left, "{side:?}: {before} and {after}");
        }
    }

    fn pills(a: &mut App, join: Join) {
        use crate::theme::Color;
        let b = &mut a.config.theme.bar;
        b.module_left = "(".into();
        b.module_right = ")".into();
        b.join = join;
        a.config.theme.colors.module_bg = Some(Color::Indexed(8));
    }

    #[test]
    fn modules_are_pills_on_a_sidebar_as_on_a_row() {
        let mut a = side_app(BarPosition::Left, "");
        pills(&mut a, Join::Pills);
        let g = left(&a, 23);
        assert_eq!(&g[33..], [" (one 1)    (two 2)", " (10:45)"]);
        assert!(a.bar_piece_at(3, 34).unwrap().boxed);
        // Joined by arrows they abut, the last onto the bar.
        pills(&mut a, Join::Arrows);
        let g = left(&a, 23);
        assert_eq!(g[34], "  10:45 \u{e0b0}", "{g:?}");
        assert_eq!(g[33], "  one 1 \u{e0b0} two 2 \u{e0b0}");
    }

    #[test]
    fn a_groups_pill_is_one_to_a_line() {
        let mut a = side_app(
            BarPosition::Left,
            r#"ranma.bar { right = { { "one", "two", "clock" } } }"#,
        );
        pills(&mut a, Join::Pills);
        a.config.theme.bar.group_separator = " | ".into();
        let g = left(&a, 23);
        assert_eq!(&g[33..], [" (one 1 | two 2)", " (10:45)"]);
    }

    #[test]
    fn modules_are_tabs_on_a_rail() {
        let mut a = side_app(BarPosition::Left, "");
        a.config.theme.bar.side_form = crate::theme::SideForm::Rail;
        pills(&mut a, Join::Pills);
        assert_eq!(
            &left(&a, 6)[28..],
            [" one ▖", "  1  ▘", "", " two ▖", "  2  ▘", "", "10:45)"],
        );
        pills(&mut a, Join::Arrows);
        let g = left(&a, 6);
        assert_eq!(g[34], "10:45\u{e0b0}");
        assert_eq!(g[33], "  2  \u{e0b0}", "no blank row between: {g:?}");
        // Mirrored on the right.
        a.config.theme.bar.position = BarPosition::Right;
        pills(&mut a, Join::Pills);
        let g = drawn(&a);
        let col = |y: usize| g[y].chars().nth(114).unwrap();
        assert_eq!((col(31), col(32), col(34)), ('▗', '▝', '('));
        // A role's ground, and a pill with no caps has no corners.
        a.config.theme.bar.module_left = String::new();
        assert_eq!(drawn(&a)[34].chars().nth(114), Some(' '));
    }

    #[test]
    fn an_icon_goes_before_the_text_in_what_reads_on_its_ground() {
        let mut a = side_app(
            BarPosition::Left,
            r#"ranma.module("clock", { icon = "C", style = "time" })"#,
        );
        assert_eq!(left(&a, 23)[34], " C 10:45");
        assert_eq!(a.bar_piece_at(1, 34).unwrap().style, Style::Dim);
        let role: crate::theme::RoleDef =
            toml::from_str("fg = \"#000000\"\nbg = \"#7aa2f7\"").unwrap();
        a.config.theme.roles.insert("time".into(), role);
        let p = a.bar_piece_at(1, 34).unwrap();
        assert_eq!((p.style, p.ground), (Style::Role(role), role.bg));
        // On a rail too, its ground the tab's.
        a.config.theme.bar.side_form = crate::theme::SideForm::Rail;
        let p = a.bar_piece_at(2, 33).unwrap();
        assert_eq!((p.text.as_str(), p.style), ("  C  ", Style::Role(role)));
    }
}
