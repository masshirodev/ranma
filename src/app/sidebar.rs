//! The bar on the left or right, from the app's state: its modules as the
//! blocks `crate::sidebar` stacks, and the one list of placed pieces that
//! drawing, clicks and hover read, whichever edge the bar is on (card c525).

use super::*;
use crate::chrome::Side;
use crate::config::TitleEntry;
use crate::sidebar::{Block, Body, Look, Row, lay_out};
use crate::theme::{BarEdge, BorderStyle, Edge};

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
            None => self.side_blocks(&bar.center, &look),
        };
        let open = self.bar_is_open();
        let mut out = if self.chrome().rail && !open {
            self.rail_pieces(width, rows)
        } else {
            lay_out(
                [
                    self.side_blocks(&bar.left, &look),
                    middle,
                    self.side_blocks(&bar.right, &look),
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

    fn side_blocks(&self, entries: &[TitleEntry], look: &Look) -> Vec<Block> {
        let priority = |n: &str| self.config.module_fits.get(n).and_then(|f| f.priority);
        entries
            .iter()
            .map(|e| match e {
                TitleEntry::Piece(n) => Block {
                    body: self.side_module(n, look),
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
                    Block {
                        body: Body::Group(
                            pieces
                                .iter()
                                .filter(|n| *n != bar::RULE)
                                .map(|n| self.side_segment(n, role, look))
                                .collect(),
                            (!sep.is_empty()).then(|| {
                                Piece::new(
                                    sep.clone(),
                                    Style::GroupSep(role.and_then(|r| r.separator)),
                                )
                            }),
                        ),
                        priority: *priority,
                    }
                }
            })
            .collect()
    }

    fn side_module(&self, name: &str, look: &Look) -> Body {
        match name {
            bar::RULE => Body::Rule(Style::Separator),
            "workspaces" => Body::Rows(self.side_workspaces(false)),
            "pane_strip" => Body::Rows(self.side_panes()),
            "title" | "message" => {
                let mut s = self.named_segment(name, self.segment(name));
                match (s.pop(), s.is_empty()) {
                    (Some(p), true) => Body::Wrap(p),
                    _ => Body::Text(Vec::new()),
                }
            }
            _ => Body::Text(self.side_segment(name, self.module_role(name), look)),
        }
    }

    /// A module's text as the row has it: held to its widths (a share is of
    /// the line here), in its role's colours, hover and all.
    fn side_segment(
        &self,
        name: &str,
        role: Option<crate::theme::RoleDef>,
        look: &Look,
    ) -> Segment {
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
                    style: Style::Dim,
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
        if let Some(r) = role {
            for p in s.iter_mut().filter(|p| p.style == Style::Normal) {
                p.style = Style::Role(r);
            }
        }
        s
    }

    /// A line a workspace: its mark, number, program's icon and name, or on
    /// a `rail` all of that but the name.
    pub(super) fn side_workspaces(&self, rail: bool) -> Vec<Row> {
        let icons = !self.config.theme.icons.is_empty();
        let mut rows: Vec<Row> = self
            .workspace_list()
            .into_iter()
            .map(|(n, current, occupied, urgent, activity, name)| {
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
                self.side_workspace(
                    (n, mark, n.to_string()),
                    icons.then_some(icon),
                    name.filter(|_| !rail),
                    (self.holder_in_use(n), rail),
                    style,
                )
            })
            .collect();
        let (has, shown) = self.scratch_state();
        if has {
            let style = if shown {
                Style::WsActive
            } else {
                Style::WsOccupied
            };
            rows.push(self.side_workspace(
                (SCRATCHPAD, ' ', "S".into()),
                icons.then_some(None),
                (!rail).then(|| "scratchpad".into()),
                (self.scratch_in_use(), rail),
                style,
            ));
        }
        rows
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
        // The receiver goes with the test's panes, which live as long.
        std::mem::forget(events);
        a.config.theme.bar.position = side;
        a.config.theme.bar.side_form = crate::theme::SideForm::Sidebar;
        size(&mut a, 120, 35);
        for m in ["one", "two", "clock"] {
            a.run_module(m);
        }
        a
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
}
