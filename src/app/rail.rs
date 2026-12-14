//! The bar on a side as a rail: what each module is in a few columns, the
//! tooltip and the message beside it, and the rail that opens into the
//! sidebar under the pointer or by a key (card c525).

use super::*;
use crate::chrome::Side;
use crate::config::{RailForm, RailFormat, TitleEntry};
use crate::screen::{Role, TipLine, key_line};
use crate::sidebar::{Look, RailBlock, RailBody, Row, Tab, lay_out_rail, split};
use crate::theme::{Glyphs, Join, RoleDef, Side as Part, SideForm, TitlePosition};

/// The rows a module lays out itself, at most: enough for a time read
/// downwards, its colon included.
const MOST_ROWS: usize = 5;

/// A module's rows on a rail, worked out when it ran: Lua never runs while
/// the bar is drawn.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RailValue {
    /// The bar text they were worked out from. A module showing another (a
    /// ranma's inside this one) is split from its text instead.
    of: String,
    rows: Vec<Piece>,
    /// All of it is the module's: no head goes over them.
    drawn: bool,
}

/// What the pointer can rest on, and what a tooltip is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BarSpot {
    Module(String),
    Workspace(u8),
}

/// A tooltip on the bar.
#[derive(Debug, Clone, PartialEq)]
pub struct BarTip {
    pub(super) at: BarSpot,
    pub title: Option<String>,
    pub lines: Vec<TipLine>,
}

/// What stands beside the bar, and the row of the bar it is level with.
#[derive(Debug, Clone, PartialEq)]
pub struct SideTip {
    pub y: u16,
    pub title: Option<String>,
    pub lines: Vec<TipLine>,
    /// The colour role of its border.
    pub border: &'static str,
}

/// The side bar's state between events.
#[derive(Debug, Default)]
pub(super) struct SideState {
    /// Open over the panes; by a key, it goes on the next one.
    open: Option<OpenBy>,
    open_due: Option<Instant>,
    close_due: Option<Instant>,
    tip: Option<BarTip>,
    spot: Option<BarSpot>,
    tip_due: Option<Instant>,
    /// The last key, so typing with the pointer parked on the rail does not
    /// open it.
    key_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenBy {
    Pointer,
    Key,
}

fn piece_text(seg: &[Piece]) -> String {
    seg.iter().map(|p| p.text.as_str()).collect()
}

impl App {
    /// Whether a rail is open over the panes now.
    pub fn bar_is_open(&self) -> bool {
        self.side.open.is_some() && self.chrome().rail
    }

    /// The open bar's columns: over the panes, which keep their size.
    pub(super) fn opened(&self, closed: Rect) -> Rect {
        let s = self.screen;
        let w = self.config.theme.bar.sidebar_width.min(s.w);
        let x = if closed.x == s.x { s.x } else { s.right() - w };
        Rect::new(x, closed.y, w, closed.h)
    }

    fn opens_on_hover(&self) -> bool {
        let c = self.chrome();
        c.rail && (c.folded || self.config.theme.bar.side_form == SideForm::Open)
    }

    fn close_side_bar(&mut self) {
        self.side.close_due = None;
        self.side.open_due = None;
        if self.side.open.take().is_some() {
            self.dirty = true;
        }
    }

    /// `bar open`, `bar close`, `bar toggle`.
    pub(super) fn bar_action(&mut self, what: crate::action::BarAction) {
        use crate::action::BarAction;
        let open = match what {
            BarAction::Open => true,
            BarAction::Close => false,
            BarAction::Toggle => !self.bar_is_open(),
        };
        if !open {
            return self.close_side_bar();
        }
        if !self.chrome().rail {
            self.status = Some("bar: only a rail opens (bar.side_form in the theme)".into());
            return;
        }
        self.close_side_bar();
        self.forget_tip();
        self.side.open = Some(OpenBy::Key);
        self.dirty = true;
    }

    /// Every event passes here first: the pointer resting on the bar or
    /// leaving it, and the keys that put what it shows away. Takes nothing.
    pub(super) fn side_bar_input(&mut self, ev: &Event, now: Instant) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                self.side.key_at = Some(now);
                self.side.open_due = None;
                self.forget_tip();
                if self.side.open == Some(OpenBy::Key) || k.code == crossterm::event::KeyCode::Esc {
                    self.close_side_bar();
                }
            }
            Event::FocusLost | Event::Resize(..) => {
                self.forget_tip();
                self.close_side_bar();
            }
            Event::Mouse(m) => match m.kind {
                MouseEventKind::Moved => self.side_bar_pointer(m.column, m.row, now),
                MouseEventKind::Down(_) => {
                    self.forget_tip();
                    self.side.open_due = None;
                    if !self.on_bar(m.column, m.row) {
                        self.close_side_bar();
                    }
                }
                // A drag across the edge, a selection: not a rest.
                _ => self.side.open_due = None,
            },
            _ => {}
        }
    }

    fn on_bar(&self, x: u16, y: u16) -> bool {
        self.bar_rect().is_some_and(|b| b.contains(x, y))
    }

    fn side_bar_pointer(&mut self, x: u16, y: u16, now: Instant) {
        if self.bar_column().is_none() || self.picker.is_some() {
            self.close_side_bar();
            return self.forget_tip();
        }
        let on = self.on_bar(x, y);
        let s = &self.config.settings;
        let (open, close, rest) = (s.bar_open_delay, s.bar_close_delay, s.bar_tooltip_delay);
        if self.bar_is_open() {
            if on {
                self.side.close_due = None;
            } else if self.side.open == Some(OpenBy::Pointer) && self.side.close_due.is_none() {
                self.side.close_due = Some(now + close);
            }
        } else {
            // Every move starts the count again: a pointer on its way across
            // never rests. Nor does one left there while somebody types.
            let typed = self.side.key_at.map(|k| k + open);
            self.side.open_due = (on && self.opens_on_hover())
                .then(|| typed.map_or(now + open, |t| t.max(now + open)));
        }
        let spot = on.then(|| self.tip_spot(x, y)).flatten();
        if spot != self.side.spot {
            self.forget_tip();
            self.side.tip_due = spot.as_ref().map(|_| now + rest);
            self.side.spot = spot;
        }
    }

    /// What a tooltip would be about here: anything on a rail that stays one
    /// (one that opens says it all itself), and in a sidebar only what was
    /// cut.
    fn tip_spot(&self, x: u16, y: u16) -> Option<BarSpot> {
        let p = self.bar_piece_at(x, y)?;
        let rail = self.chrome().rail && !self.bar_is_open();
        if (rail && self.opens_on_hover()) || (!rail && !p.text.trim_end().ends_with('…')) {
            return None;
        }
        match (p.click, p.module) {
            (Some(Click::Workspace(n)), _) => Some(BarSpot::Workspace(n)),
            (_, Some(m)) if m != "mode" && m != "message" => Some(BarSpot::Module(m)),
            _ => None,
        }
    }

    fn forget_tip(&mut self) {
        self.side.tip_due = None;
        self.side.spot = None;
        if self.side.tip.take().is_some() {
            self.dirty = true;
        }
    }

    pub(super) fn side_bar_deadline(&self) -> Option<Instant> {
        [self.side.open_due, self.side.close_due, self.side.tip_due]
            .into_iter()
            .flatten()
            .min()
    }

    pub(super) fn side_bar_timers(&mut self, now: Instant) {
        if self.side.close_due.is_some_and(|t| t <= now) {
            self.close_side_bar();
        }
        if self.side.open_due.is_some_and(|t| t <= now) {
            self.side.open_due = None;
            if self.opens_on_hover() && self.picker.is_none() {
                self.forget_tip();
                self.side.open = Some(OpenBy::Pointer);
                self.dirty = true;
            }
        }
        if self.side.tip_due.is_some_and(|t| t <= now) {
            self.side.tip_due = None;
            if let Some(at) = self.side.spot.clone() {
                self.side.tip = self.tip_for(at);
                self.dirty = true;
            }
        }
    }

    /// `ranma.tooltip({ bar = name }, ...)`; `None` takes it down.
    pub(super) fn plugin_bar_tip(&mut self, tip: Option<(String, Option<String>, Vec<TipLine>)>) {
        self.side.tip = tip.map(|(name, title, lines)| BarTip {
            at: BarSpot::Module(name),
            title,
            lines,
        });
        self.side.spot = self.side.tip.as_ref().map(|t| t.at.clone());
        self.dirty = true;
    }

    /// A module's bar text in full, then what it adds (`tooltip`), then what
    /// a click does (`click_hint`); a workspace's name and panes.
    fn tip_for(&mut self, at: BarSpot) -> Option<BarTip> {
        let (title, lines) = match &at {
            BarSpot::Workspace(n) => self.workspace_tip(*n),
            BarSpot::Module(name) => {
                let text = piece_text(&self.segment(name));
                let rail = self.config.module_rails.get(name).cloned();
                let mut title = Some(text.trim().to_string()).filter(|t| !t.is_empty());
                let mut lines = Vec::new();
                if let Some(key) = rail.as_ref().and_then(|r| r.tooltip.clone()) {
                    let said = self.call_lua(|lua| {
                        let f: Function = lua.registry_value(&key)?;
                        match f.call::<Option<mlua::Table>>(())? {
                            Some(t) => crate::luaui::tip_content(&t).map(Some),
                            None => Ok(None),
                        }
                    });
                    if let Some(Some((t, l))) = said {
                        title = t.or(title);
                        lines = l;
                    }
                }
                if let Some(hint) = rail.and_then(|r| r.click_hint) {
                    lines.push(key_line(&[("click", &hint)]));
                } else if name == "session" {
                    lines.push(key_line(&[("click", "sessions")]));
                }
                (title, lines)
            }
        };
        (title.is_some() || !lines.is_empty()).then_some(BarTip { at, title, lines })
    }

    fn workspace_tip(&self, n: u8) -> (Option<String>, Vec<TipLine>) {
        let (title, panes) = if n == SCRATCHPAD {
            ("scratchpad".to_string(), self.scratch.panes())
        } else {
            let name = self
                .workspace_list()
                .into_iter()
                .find(|w| w.0 == n)
                .and_then(|w| w.5);
            (
                name.map_or(n.to_string(), |s| format!("{n}:{s}")),
                self.workspaces
                    .get(&n)
                    .map(|w| w.panes())
                    .unwrap_or_default(),
            )
        };
        let names: Vec<String> = panes
            .iter()
            .map(|id| match self.programs.get(id) {
                Some(p) => p.clone(),
                None => self.chip_label(*id),
            })
            .collect();
        let lines = if names.is_empty() {
            Vec::new()
        } else {
            vec![vec![(names.join(", "), Role::Dim, false)]]
        };
        (Some(title), lines)
    }

    /// What stands beside the bar now: a tooltip, else the message a rail
    /// has no room for.
    pub fn side_tip(&self) -> Option<SideTip> {
        let bar = self.bar_column()?;
        let cells = self.bar_cells(bar);
        let row = |f: &dyn Fn(&Piece) -> bool| {
            cells
                .iter()
                .find(|(_, _, p)| f(p) && !p.text.trim().is_empty())
                .map(|(_, y, _)| bar.y + y)
        };
        if let Some(t) = &self.side.tip {
            let y = row(&|p| match &t.at {
                BarSpot::Module(m) => p.module.as_ref() == Some(m),
                BarSpot::Workspace(n) => p.click == Some(Click::Workspace(*n)),
            })?;
            return Some(SideTip {
                y,
                title: t.title.clone(),
                lines: t.lines.clone(),
                border: "bar_dim",
            });
        }
        if !self.chrome().rail || self.bar_is_open() {
            return None;
        }
        let text = self.bar_message()?;
        let error = self.message_piece(text.clone()).click.is_some();
        Some(SideTip {
            y: row(&|p| p.module.as_deref() == Some("message"))?,
            title: None,
            lines: vec![vec![(text, Role::Normal, false)]],
            border: if error { "bar_urgent" } else { "bar_accent" },
        })
    }

    /// A tooltip a plugin put on a module of a bar that is a row, and the
    /// cell it hangs from.
    pub fn row_tip(&self) -> Option<(u16, u16, &BarTip)> {
        let bar = self.bar_rect()?;
        let t = self.side.tip.as_ref()?;
        if self.bar_column().is_some() {
            return None;
        }
        let BarSpot::Module(m) = &t.at else {
            return None;
        };
        self.bar_cells(bar)
            .iter()
            .find(|(_, _, p)| p.module.as_ref() == Some(m))
            .map(|(x, y, _)| (bar.x + x, bar.y + y, t))
    }

    /// A press on the message beside a rail takes it down.
    pub(super) fn press_flag(&mut self, x: u16, y: u16) -> bool {
        if self.side.tip.is_some() || self.status.is_none() {
            return false;
        }
        let hit = self
            .side_tip()
            .is_some_and(|t| self.side_tip_rect(&t).contains(x, y));
        if hit {
            self.status = None;
            self.status_seen = None;
            self.dirty = true;
        }
        hit
    }

    /// Where [`SideTip`] is drawn: beside the bar, its first line level with
    /// the row it is about, kept on the screen.
    pub fn side_tip_rect(&self, t: &SideTip) -> Rect {
        let free = self.beside_open_bar();
        let (w, h) = crate::screen::side_tip_size(t.title.as_deref(), &t.lines, free.w, free.h);
        let x = if self.bar_side() == Some(Side::Right) {
            free.right().saturating_sub(w)
        } else {
            free.x
        };
        let y =
            t.y.saturating_sub(1)
                .min(free.bottom().saturating_sub(h))
                .max(free.y);
        Rect::new(x, y, w, h)
    }

    fn beside_open_bar(&self) -> Rect {
        let s = self.screen;
        match self.bar_column() {
            Some(b) if b.x == s.x => Rect::new(b.right(), b.y, s.right() - b.right(), b.h),
            Some(b) => Rect::new(s.x, b.y, b.x - s.x, b.h),
            None => s,
        }
    }

    // ---- what a module is on a rail --------------------------------------

    /// Work out a module's rows, as its value is set. `value` is what its
    /// render returned, `line` what `%s` stands for.
    pub(super) fn set_rail_value(
        &mut self,
        name: &str,
        seg: &Segment,
        value: Option<&Value>,
        line: Option<&str>,
    ) {
        let of = piece_text(seg);
        let style = seg
            .iter()
            .find(|p| !p.text.trim().is_empty())
            .map_or(Style::Normal, |p| p.style);
        let rail = self.config.module_rails.get(name).cloned();
        let who = format!("ranma.module(\"{name}\")");
        let plain = |rows: Vec<String>| {
            rows.into_iter()
                .filter(|r| !r.trim().is_empty())
                .take(MOST_ROWS)
                .map(|r| Piece::new(r, style))
                .collect::<Vec<_>>()
        };
        let drawn = match rail.as_ref().and_then(|r| r.form.as_ref()) {
            Some(RailForm::Draw(key)) if !of.trim().is_empty() => {
                let width = self.config.theme.bar.rail_width.saturating_sub(1);
                let text = of.clone();
                self.call_lua(|lua| {
                    let f: Function = lua.registry_value(key)?;
                    f.call::<Value>((width, text))
                })
                .and_then(|v| {
                    rail_rows(&v, style, &self.config.theme.roles, &who)
                        .map_err(|e| crate::journal::error(format!("{who}: rail {e}")))
                        .ok()
                })
            }
            _ => None,
        };
        let rows = match drawn {
            Some(rows) => Some((rows, true)),
            None => match (rail.and_then(|r| r.format), line) {
                (Some(RailFormat::Line(f)), Some(l)) => {
                    let text = f.replace("%s", l);
                    Some((plain(text.lines().map(str::to_string).collect()), false))
                }
                (Some(RailFormat::Fields(f)), _) => self.field_rows(name, value).map(|fields| {
                    let text =
                        f.render(|n| fields.iter().find(|(k, _)| k == n).map(|f| f.1.clone()));
                    (plain(text.lines().map(str::to_string).collect()), false)
                }),
                (_, Some(l)) => Some((plain(split(name, l, usize::MAX).1), false)),
                _ => self
                    .field_rows(name, value)
                    .map(|f| (plain(f.into_iter().map(|(_, v)| v).collect()), false)),
            },
        };
        match rows {
            Some((rows, drawn)) => {
                let v = RailValue { of, rows, drawn };
                self.rail_values.insert(name.to_string(), v);
            }
            None => {
                self.rail_values.remove(name);
            }
        }
    }

    /// A fields module's values, in the order it declared them.
    fn field_rows(&self, name: &str, value: Option<&Value>) -> Option<Vec<(String, String)>> {
        let Some(ModuleKind::Lua {
            fields: Some(f), ..
        }) = self.config.modules.get(name).map(|m| &m.kind)
        else {
            return None;
        };
        let Some(Value::Table(t)) = value else {
            return None;
        };
        if !t.get::<Value>("text").is_ok_and(|v| v.is_nil()) {
            return None;
        }
        Some(
            f.names
                .iter()
                .filter_map(|n| {
                    let v = t.get::<Option<String>>(n.as_str()).ok().flatten()?;
                    Some((n.clone(), v))
                })
                .collect(),
        )
    }

    pub(super) fn rail_pieces(&self, width: u16, rows: u16) -> Vec<(u16, u16, Piece)> {
        let bar = &self.config.bar;
        let look = Look {
            width,
            rows,
            right: self.bar_side() == Some(Side::Right),
            title_lines: 1,
        };
        let message = !bar.all().any(|n| n == "message") && self.bar_message().is_some();
        let middle = if message {
            self.rail_module("message", None, Part::Center, &look)
                .into_iter()
                .collect()
        } else {
            self.rail_blocks(&bar.center, Part::Center, &look)
        };
        lay_out_rail(
            [
                self.rail_blocks(&bar.left, Part::Left, &look),
                middle,
                self.rail_blocks(&bar.right, Part::Right, &look),
            ],
            &look,
            &Piece::new("⋯", Style::Dim).on_click(Click::OpenBar),
        )
    }

    fn rail_blocks(&self, entries: &[TitleEntry], part: Part, look: &Look) -> Vec<RailBlock> {
        let own = |n: &String| self.config.module_fits.get(n).and_then(|f| f.priority);
        let mut out = Vec::new();
        for e in entries {
            let (names, group, role): (&[String], Option<u8>, Option<RoleDef>) = match e {
                TitleEntry::Piece(n) => (std::slice::from_ref(n), None, None),
                // Two rows a module: a group gives way one at a time here.
                TitleEntry::Group {
                    pieces,
                    priority,
                    style,
                } => (
                    pieces,
                    *priority,
                    style.as_deref().and_then(|s| self.role_named(s)),
                ),
            };
            for n in names {
                if let Some(mut b) = self.rail_module(n, role, part, look) {
                    b.priority = own(n)
                        .or(group)
                        .filter(|_| !matches!(n.as_str(), bar::RULE | "workspaces" | "mode"));
                    out.push(b);
                }
            }
        }
        out
    }

    fn rail_module(
        &self,
        name: &str,
        role: Option<RoleDef>,
        part: Part,
        look: &Look,
    ) -> Option<RailBlock> {
        let room = look.width.saturating_sub(1) as usize;
        let block = |body| {
            Some(RailBlock {
                body,
                priority: None,
                spare: false,
            })
        };
        let row = |p: Piece, filled: bool| Row {
            short: p.clone(),
            pieces: vec![p],
            filled,
            folds: false,
        };
        let rail = self.config.module_rails.get(name);
        let form = rail.and_then(|r| r.form.clone());
        if matches!(form, Some(RailForm::Hide)) {
            return None;
        }
        let seg = self.named_segment(name, self.segment(name));
        match name {
            bar::RULE => return block(RailBody::Rule(Style::Separator)),
            "workspaces" => return block(RailBody::Rows(self.side_workspaces(true))),
            "mode" => {
                let rows: Vec<Row> = seg
                    .into_iter()
                    .filter(|p| !p.text.trim().is_empty())
                    .map(|mut p| {
                        let filled = p.style == Style::Mode;
                        p.text = mode_label(p.text.trim(), room);
                        row(p, filled)
                    })
                    .collect();
                return block(RailBody::Rows(rows));
            }
            "session" => {
                let mut p = seg.into_iter().next()?;
                p.text = crate::sidebar::shorten(p.text.trim(), room);
                return Some(RailBlock {
                    body: RailBody::Rows(vec![row(p, false)]),
                    priority: None,
                    spare: true,
                });
            }
            "pane_strip" => {
                let ws = self.active();
                let panes = ws.panes();
                let at = panes.iter().position(|p| Some(*p) == ws.focused)? + 1;
                if panes.len() < 2 {
                    return None;
                }
                let mut p = Piece::new(format!("{at}/{}", panes.len()), Style::Normal)
                    .on_click(Click::Panes);
                p.module = Some(name.into());
                return block(RailBody::Item {
                    head: None,
                    values: vec![p],
                    tab: None,
                });
            }
            "message" => {
                let msg = self.message_piece(self.bar_message()?);
                let error = msg.click.is_some();
                let nerd = self.config.theme.bar.glyphs == Glyphs::Nerd;
                let mark = match (nerd, error) {
                    (true, true) => "\u{f0028}",
                    (true, false) => "\u{f02fd}",
                    (false, true) => "!",
                    (false, false) => "i",
                };
                return block(RailBody::Item {
                    head: None,
                    values: vec![Piece {
                        text: mark.into(),
                        style: if error { Style::Urgent } else { Style::Accent },
                        module: Some(name.into()),
                        ..msg
                    }],
                    tab: None,
                });
            }
            // On the focused pane's border already.
            "title" if form.is_none() && self.border_says_title() => return None,
            _ => {}
        }
        let text = piece_text(&seg);
        let first = seg.into_iter().find(|p| !p.text.trim().is_empty())?;
        let role = role.or_else(|| self.module_role(name));
        let on = role.and_then(|r| r.bg);
        let colors = &self.config.theme.colors;
        let like = |text: String, style: Style| Piece {
            text,
            style: match (role, style) {
                (Some(r), Style::Normal) => Style::Role(r),
                // A head is dim, unless its ground has a text colour.
                (Some(r), Style::Dim) if on.is_some() && r.fg.is_some() => Style::Role(r),
                _ => style,
            },
            boxed: on.or(colors.module_bg).is_some(),
            ground: on,
            ..first.clone()
        };
        let (found, texts) = split(name, &text, room);
        let cached = self.rail_values.get(name).filter(|v| v.of == text);
        let values: Vec<Piece> = match cached {
            Some(v) => v
                .rows
                .iter()
                .map(|p| {
                    let hovered = self.bar_hover == Some(BarHover::Module(name.into()));
                    let st = if hovered { first.style } else { p.style };
                    like(p.text.clone(), st)
                })
                .collect(),
            None => texts.into_iter().map(|t| like(t, first.style)).collect(),
        };
        let icon = self.module_icon(name).map(str::to_string).or(found);
        let timed = values
            .first()
            .is_some_and(|v| crate::sidebar::is_time(&v.text));
        let head = match &form {
            Some(RailForm::Value) => None,
            _ if cached.is_some_and(|v| v.drawn) => None,
            // A time says what it is.
            None if timed && icon.is_none() => None,
            _ => Some(like(
                icon.unwrap_or_else(|| name.chars().take(room).collect()),
                Style::Dim,
            )),
        };
        let values = match form {
            Some(RailForm::Icon) => Vec::new(),
            _ => values,
        };
        block(RailBody::Item {
            head,
            values,
            tab: self.rail_tab(role, part, look).map(Box::new),
        })
    }

    /// The tab a module with a ground is, in the shape of its side's pills.
    fn rail_tab(&self, role: Option<RoleDef>, part: Part, look: &Look) -> Option<Tab> {
        let shape = self.config.theme.bar.shape(part);
        let role = role.filter(|r| r.bg.is_some());
        let ground = role
            .and_then(|r| r.bg)
            .or(self.config.theme.colors.module_bg)?;
        if shape.join == Join::Arrows {
            let glyph = if look.right { "\u{e0b2}" } else { "\u{e0b0}" };
            let p = Some(Piece::new(glyph, Style::Arrow(Some(ground), None)));
            return Some(Tab {
                edge: [p.clone(), p.clone(), p.clone()],
                only: p,
                abuts: true,
            });
        }
        let own = role.filter(|r| r.left.is_some() || r.right.is_some());
        let (left, right) = match own {
            Some(r) => (
                r.left.map(String::from).unwrap_or_default(),
                r.right.map(String::from).unwrap_or_default(),
            ),
            None => (shape.module_left, shape.module_right),
        };
        let style = role.map_or(Style::Cap, Style::RoleCap);
        let cap = |s: &str| Some(Piece::new(s, style));
        let round = if look.right { &left } else { &right };
        // Square pills, with no caps, have no corners to cut either.
        let edge = match (round.is_empty(), look.right) {
            (true, _) => [None, None, None],
            (false, false) => [cap("▖"), cap("▌"), cap("▘")],
            (false, true) => [cap("▗"), cap("▐"), cap("▝")],
        };
        Some(Tab {
            edge,
            only: cap(round).filter(|_| !round.is_empty()),
            abuts: false,
        })
    }

    /// A module's icon: the theme's for it, its own, or a built-in's.
    pub(super) fn module_icon(&self, name: &str) -> Option<&str> {
        let bar = &self.config.theme.bar;
        bar.icons
            .get(name)
            .map(String::as_str)
            .or_else(|| self.config.module_rails.get(name)?.icon.as_deref())
            .or(match (bar.glyphs, name) {
                (Glyphs::Nerd, "cpu") => Some("\u{f4bc}"),
                (Glyphs::Nerd, "mem") => Some("\u{efc5}"),
                (Glyphs::Nerd, "title") => self.config.theme.icon(
                    self.focused()
                        .and_then(|f| self.programs.get(&f))
                        .map(String::as_str),
                ),
                _ => None,
            })
    }

    fn border_says_title(&self) -> bool {
        use crate::theme::{BorderStyle, Edge};
        let b = &self.config.theme.border;
        let edge = match b.title {
            TitlePosition::Top => Edge::Top,
            TitlePosition::Bottom => Edge::Bottom,
            TitlePosition::Off => return false,
        };
        b.style != BorderStyle::None && b.edges(false).contains(&edge)
    }
}

/// A mode's chip in `room` cells.
fn mode_label(text: &str, room: usize) -> String {
    let text = match text.strip_prefix("⇉ sync ") {
        Some(n) => format!("⇉{n}"),
        None if text == "SEARCH" && room < 6 => "SRCH".into(),
        None => text.to_string(),
    };
    let cut: String = text.chars().take(room).collect();
    if cut.chars().count() + 2 <= room {
        format!(" {cut}")
    } else {
        cut
    }
}

/// What a `rail` function returned: text, `{ text, style = }`, or a list of
/// those, up to five rows; a line break in a text starts another. Nothing is
/// no rows.
fn rail_rows(
    v: &Value,
    style: Style,
    roles: &std::collections::BTreeMap<String, crate::theme::RoleDef>,
    who: &str,
) -> Result<Vec<Piece>, String> {
    let mut out = Vec::new();
    let mut one = |v: &Value| -> Result<(), String> {
        let (text, st) = match v {
            Value::String(s) => (s.to_string_lossy(), style),
            Value::Integer(n) => (n.to_string(), style),
            Value::Table(t) => {
                let text: String = t
                    .get::<Option<String>>("text")
                    .ok()
                    .flatten()
                    .or_else(|| t.get::<Option<String>>(1).ok().flatten())
                    .ok_or("returned a row with no text")?;
                let st = t.get::<Option<String>>("style").ok().flatten();
                (
                    text,
                    st.map_or(style, |s| Style::from_name_or_normal(&s, roles, who)),
                )
            }
            other => return Err(format!("returned a {} for a row", other.type_name())),
        };
        out.extend(
            text.lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| Piece::new(l, st)),
        );
        Ok(())
    };
    match v {
        Value::Nil => {}
        Value::Table(t) if t.get::<Value>("text").is_ok_and(|v| v.is_nil()) => {
            for row in t.sequence_values::<Value>() {
                one(&row.map_err(|e| e.to_string())?)?;
            }
        }
        v => one(v)?,
    }
    if out.len() > MOST_ROWS {
        return Err(format!(
            "returned {} rows; a module takes {MOST_ROWS} at most",
            out.len()
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;
    use crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend};

    const MS: fn(u64) -> Duration = Duration::from_millis;

    /// A 120x35 app with a bar of `form` on the left, the clock's rows fixed.
    fn rail_app(form: SideForm, more: &str) -> App {
        let src = format!(
            r#"
            ranma.bar {{
              left = {{ "mode", "session", "workspaces" }},
              center = {{ "title" }},
              right = {{ "net", "disk", "when" }},
            }}
            ranma.module("net", {{ interval = 60, fields = {{ "down", "up" }},
              format = "{{down}} and {{up}}",
              render = function() return {{ down = "↓1.2M", up = "↑40K" }} end }})
            ranma.module("disk", {{ interval = 60, click_hint = "btop",
              on_click = function() clicked = true end,
              tooltip = function() return {{ lines = {{ "of 1.8T" }} }} end,
              render = function() return {{ text = "disk 61%", style = "urgent" }} end }})
            ranma.module("when", {{ interval = 60,
              render = function() return "Mon 14 Dec  10:45" end,
              rail = function(w) return {{ "10:45", {{ "Mo 14", style = "dim" }} }} end }})
            {more}
            "#
        );
        let (mut a, events) = app(Some(&src));
        // The receiver goes with the test's panes, which live as long.
        std::mem::forget(events);
        a.config.theme.bar.position = crate::theme::BarPosition::Left;
        a.config.theme.bar.side_form = form;
        size(&mut a, 120, 35);
        run_all(&mut a);
        a
    }

    fn run_all(a: &mut App) {
        let names: Vec<String> = a.config.modules.keys().cloned().collect();
        for n in names {
            a.run_module(&n);
        }
    }

    fn size(a: &mut App, w: u16, h: u16) {
        a.handle(AppEvent::Input(Event::Resize(w, h)));
    }

    fn mouse(a: &mut App, kind: MouseEventKind, x: u16, y: u16) {
        a.handle_input(Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }));
    }

    fn key(a: &mut App, c: KeyCode) {
        a.handle_input(Event::Key(KeyEvent::new(c, KeyModifiers::NONE)));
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

    /// The rail's own columns.
    fn rail(a: &App) -> Vec<String> {
        drawn(a)
            .iter()
            .map(|l| l.chars().take(6).collect::<String>().trim_end().to_string())
            .collect()
    }

    #[test]
    fn a_rail_is_six_columns_of_heads_over_values() {
        let mut a = rail_app(SideForm::Rail, "");
        open(&mut a, "sleep 60");
        assert_eq!(a.bar_rect(), Some(Rect::new(0, 0, 6, 35)));
        assert_eq!(a.frame().views[0].outer, Rect::new(6, 0, 114, 35));
        let g = rail(&a);
        assert_eq!(g[0], " 1");
        assert_eq!(
            &g[26..],
            [
                " net", "↓1.2M", "↑40K", "", "disk", " 61%", "", "10:45", "Mo 14"
            ]
        );
        // A value keeps its style, its head is dim, a row may have its own.
        let style = |y: u16| a.bar_piece_at(2, y).unwrap().style;
        assert_eq!((style(30), style(31)), (Style::Dim, Style::Urgent));
        assert_eq!((style(33), style(34)), (Style::Normal, Style::Dim));
    }

    #[test]
    fn a_module_says_what_it_is_on_a_rail() {
        let a = rail_app(
            SideForm::Rail,
            r#"
            ranma.module("net", { rail_format = "{up}", icon = "N" })
            ranma.module("disk", { rail = "icon", icon = "D" })
            ranma.module("title", { rail = "hide" })
            "#,
        );
        assert_eq!(
            &rail(&a)[28..],
            ["  N", "↑40K", "", "  D", "", "10:45", "Mo 14"]
        );
    }

    /// The owner's clock: a digit a row, read downwards.
    #[test]
    fn a_clock_may_be_read_downwards() {
        let a = rail_app(
            SideForm::Rail,
            r#"ranma.module("when", { rail = function(w, text)
                 return (text:match("%d+:%d+"):gsub(".", "%0\n")) end })"#,
        );
        assert_eq!(&rail(&a)[30..], ["  1", "  0", "  :", "  4", "  5"]);
        // More than five rows is the log's, and the text is split instead.
        let a = rail_app(
            SideForm::Rail,
            r#"ranma.module("when", { rail = function() return { "1", "2", "3", "4", "5", "6" } end })"#,
        );
        assert_eq!(&rail(&a)[32..], ["10:45", " Mon", " 14"]);
    }

    /// The default clocks are the handoff's, and one written anew is not
    /// drawn as the default's.
    #[test]
    fn the_default_clocks_have_a_rail_form() {
        let one = |src: &str| {
            let (mut a, _e) = app(Some(src));
            a.config.theme.bar.position = crate::theme::BarPosition::Left;
            size(&mut a, 120, 35);
            run_all(&mut a);
            let v = a.rail_values.get("datetime").cloned();
            v.map(|v| v.rows.iter().map(|p| p.text.clone()).collect::<Vec<_>>())
        };
        let rows = one("").unwrap();
        assert!(crate::sidebar::is_time(&rows[0]), "{rows:?}");
        assert_eq!(rows[1].chars().count(), 5, "{rows:?}");
        assert_eq!(
            one(
                r#"ranma.module("datetime", { interval = 60, render = function() return "x" end })"#
            ),
            None
        );
    }

    #[test]
    fn module_rail_options_are_checked() {
        let err = |src: &str| {
            format!(
                "{:#}",
                crate::config::load_from(None, None, Some(src)).unwrap_err()
            )
        };
        for (src, want) in [
            (r#"ranma.module("cpu", { icon = "wide" })"#, "icon"),
            (r#"ranma.module("cpu", { rail = "flat" })"#, "rail"),
            (r#"ranma.module("cpu", { tooltip = "x" })"#, "tooltip"),
            (r#"ranma.module("cpu", { click_hint = 3 })"#, "click_hint"),
            (r#"ranma.module("cpu", { rail_format = 3 })"#, "rail_format"),
            (r#"ranma.module("cpu", { rail_format = "x" })"#, "%s"),
            (r#"ranma.module("title", { rail_format = "x" })"#, "title"),
            (r#"ranma.module("clock", { rail_format = "x" })"#, "fields"),
            (
                r#"ranma.module("workspaces", { rail = function() end })"#,
                "built in",
            ),
            ("ranma.set { bar_open_delay = 9000 }", "bar_open_delay"),
            (
                r#"ranma.module("f", { fields = { "a" }, format = "{a}", rail_format = "{b}",
                   render = function() end })"#,
                "rail_format",
            ),
        ] {
            let e = err(src);
            assert!(e.contains(want), "{src}: {e}");
        }
    }

    #[test]
    fn a_tooltip_stands_beside_the_module_the_pointer_rests_on() {
        let mut a = rail_app(SideForm::Rail, "");
        open(&mut a, "sleep 60");
        let t = Instant::now();
        a.side_bar_pointer(2, 31, t);
        assert!(a.side_tip().is_none(), "not before it rests");
        assert_eq!(a.side_bar_deadline(), Some(t + MS(150)));
        a.side_bar_timers(t + MS(150));
        let g = drawn(&a);
        // Level with the module's head, its tick on that row.
        assert!(g[29].chars().nth(6) == Some('╭'), "{}", g[29]);
        assert!(g[30].contains("┤ disk 61%"), "{}", g[30]);
        assert!(g[31].contains("│ of 1.8T"), "{}", g[31]);
        assert!(g[32].contains("click btop"), "{}", g[32]);
        // Along the same module it stays; off it, it goes.
        a.side_bar_pointer(3, 30, t + MS(200));
        assert!(a.side_tip().is_some());
        a.side_bar_pointer(3, 20, t + MS(210));
        assert!(a.side_tip().is_none());
        // A workspace says its name and its panes.
        a.side_bar_pointer(1, 0, t);
        a.side_bar_timers(t + MS(150));
        let tip = a.side_tip().unwrap();
        assert!(tip.title.unwrap().starts_with('1'), "{:?}", tip.lines);
        assert_eq!(tip.lines.len(), 1);
        key(&mut a, KeyCode::Char('x'));
        assert!(a.side_tip().is_none(), "any key");
    }

    #[test]
    fn a_rail_opens_over_the_panes_where_the_pointer_rests() {
        let mut a = rail_app(SideForm::Open, "");
        let pane = open(&mut a, "sleep 60");
        let before = a.frame().views[0];
        let t = Instant::now();
        a.side.key_at = None;
        a.side_bar_pointer(2, 10, t);
        // Each move starts the count again.
        a.side_bar_pointer(2, 11, t + MS(200));
        a.side_bar_timers(t + MS(300));
        assert!(!a.bar_is_open());
        a.side_bar_timers(t + MS(500));
        assert!(a.bar_is_open());
        assert!(a.side_tip().is_none(), "no tooltip on a rail that opens");
        // The panes are where they were, the bar over them.
        assert_eq!(a.bar_rect(), Some(Rect::new(0, 0, 24, 35)));
        assert_eq!(a.frame().views[0].outer, before.outer);
        assert_eq!(a.desk_area().x, 6);
        let g = drawn(&a);
        assert_eq!(g[20].chars().nth(23), Some('│'), "its edge");
        assert!(g[33].starts_with(" disk 61%"), "{}", g[33]);
        // A press on it is the bar's, whatever is under it.
        mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 6, 20);
        assert!(a.drag.is_none() && a.bar_is_open(), "the pane's border");
        mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 2, 33);
        assert!(a.config.lua.globals().get::<bool>("clicked").unwrap());
        // Off it and back within the pause, it stays; off it, it goes.
        a.side_bar_pointer(30, 10, t);
        a.side_bar_pointer(20, 10, t + MS(100));
        a.side_bar_timers(t + MS(900));
        assert!(a.bar_is_open());
        a.side_bar_pointer(30, 10, t + MS(1000));
        a.side_bar_pointer(31, 10, t + MS(1300));
        a.side_bar_timers(t + MS(1400));
        assert!(!a.bar_is_open());
        assert_eq!(a.focused(), Some(pane));
    }

    #[test]
    fn typing_or_dragging_with_the_pointer_on_a_rail_does_not_open_it() {
        let mut a = rail_app(SideForm::Open, "");
        let t = Instant::now();
        a.side.key_at = Some(t);
        a.side_bar_pointer(2, 10, t + MS(250));
        assert_eq!(a.side_bar_deadline(), Some(t + MS(550)));
        key(&mut a, KeyCode::Char('x'));
        assert_eq!(a.side.open_due, None);
        a.side_bar_pointer(2, 11, t);
        mouse(&mut a, MouseEventKind::Drag(MouseButton::Left), 2, 12);
        assert_eq!(a.side.open_due, None);
    }

    #[test]
    fn esc_a_press_outside_and_losing_focus_close_it_at_once() {
        let shut = |f: &dyn Fn(&mut App)| {
            let mut a = rail_app(SideForm::Open, "");
            open(&mut a, "sleep 60");
            a.side.open = Some(OpenBy::Pointer);
            f(&mut a);
            !a.bar_is_open()
        };
        assert!(shut(&|a| key(a, KeyCode::Esc)));
        assert!(shut(&|a| mouse(
            a,
            MouseEventKind::Down(MouseButton::Left),
            60,
            10
        )));
        assert!(shut(&|a| a.handle_input(Event::FocusLost)));
        assert!(
            !shut(&|a| key(a, KeyCode::Char('x'))),
            "the pointer holds it"
        );
    }

    #[test]
    fn a_key_opens_any_rail_until_the_next_one() {
        let mut a = rail_app(SideForm::Rail, "");
        a.run_action("bar toggle".parse().unwrap());
        assert!(a.bar_is_open());
        a.run_action("bar toggle".parse().unwrap());
        assert!(!a.bar_is_open());
        a.run_action("bar open".parse().unwrap());
        // The pointer passing by is not what holds it.
        a.side_bar_pointer(60, 10, Instant::now());
        assert_eq!(a.side.close_due, None);
        key(&mut a, KeyCode::Char('x'));
        assert!(!a.bar_is_open());
        a.run_action("bar close".parse().unwrap());
        // A sidebar, or a row, has nothing to open.
        a.config.theme.bar.side_form = SideForm::Sidebar;
        a.run_action("bar open".parse().unwrap());
        assert!(!a.bar_is_open());
        assert!(a.status.as_deref().unwrap().contains("rail"));
        assert!("bar sideways".parse::<Action>().is_err());
        assert!("bar".parse::<Action>().is_err());
        assert_eq!(
            "bar toggle".parse::<Action>().unwrap().to_string(),
            "bar toggle"
        );
    }

    #[test]
    fn a_sidebar_short_of_columns_is_a_rail_that_opens() {
        let mut a = rail_app(SideForm::Sidebar, "");
        size(&mut a, 80, 24);
        assert_eq!(a.bar_rect().map(|b| b.w), Some(6));
        assert!(a.opens_on_hover());
        size(&mut a, 120, 24);
        assert_eq!(a.bar_rect().map(|b| b.w), Some(24));
    }

    #[test]
    fn a_message_flies_beside_the_rail_until_pressed() {
        let mut a = rail_app(SideForm::Rail, "");
        open(&mut a, "sleep 60");
        a.status = Some("copied 2 characters".into());
        let t = a.side_tip().unwrap();
        assert_eq!(t.border, "bar_accent");
        let g = drawn(&a);
        assert_eq!(g[t.y as usize].chars().nth(2), Some('i'));
        assert!(g[t.y as usize].contains("┤ copied 2 characters"));
        mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 12, t.y);
        assert_eq!(a.status, None);
        a.status = Some("it broke".into());
        a.error_status = a.status.clone();
        assert_eq!(a.side_tip().unwrap().border, "bar_urgent");
        // In the open bar there is room for it.
        a.side.open = Some(OpenBy::Key);
        assert!(a.side_tip().is_none());
        assert!(drawn(&a).iter().any(|l| l.starts_with(" it broke")));
    }

    #[test]
    fn a_plugin_anchors_a_tooltip_to_a_module_on_any_bar() {
        let tip = r#"ranma.bind("b", function()
            ranma.tooltip({ bar = "disk" }, { title = "Disks", lines = { "two" } }) end)"#;
        let mut a = rail_app(SideForm::Rail, tip);
        let show = |a: &mut App| {
            a.call_lua(|lua| {
                lua.load(
                    r#"ranma.tooltip({ bar = "disk" }, { title = "Disks", lines = { "two" } })"#,
                )
                .exec()
            })
        };
        show(&mut a).unwrap();
        assert!(drawn(&a)[30].contains("┤ Disks"));
        a.config.theme.bar.position = crate::theme::BarPosition::Bottom;
        size(&mut a, 120, 35);
        show(&mut a).unwrap();
        let g = drawn(&a);
        assert!(g[34].contains("disk 61%"), "{}", g[34]);
        assert!(g[31].contains("Disks") && g[32].contains("two"), "{g:?}");
        a.call_lua(|lua| lua.load("ranma.tooltip(nil)").exec())
            .unwrap();
        assert!(a.row_tip().is_none());
        let both = a.call_lua(|lua| {
            lua.load(r#"ranma.tooltip({ bar = "x", line = 1 }, { title = "t" })"#)
                .exec()
        });
        assert!(both.is_none());
    }

    #[test]
    fn a_mode_is_cut_to_the_rail() {
        assert_eq!(mode_label("WM", 5), " WM");
        assert_eq!(mode_label("COPY", 5), "COPY");
        assert_eq!(mode_label("SEARCH", 5), "SRCH");
        assert_eq!(mode_label("SEARCH", 8), " SEARCH");
        assert_eq!(mode_label("⇉ sync 2", 5), " ⇉2");
        let mut a = rail_app(SideForm::Rail, "");
        a.mode = Mode::Wm;
        let g = rail(&a);
        assert_eq!((g[0].as_str(), g[1].as_str()), (" WM", " 1"));
    }

    #[test]
    fn what_a_rail_cannot_show_is_behind_its_last_row() {
        let mut a = rail_app(
            SideForm::Rail,
            r#"ranma.module("workspaces", { show = 8 })"#,
        );
        size(&mut a, 120, 11);
        let g = rail(&a);
        assert_eq!(g[10], "  ⋯", "{g:?}");
        assert_eq!(g[9], "10:45");
        mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 2, 10);
        assert!(a.bar_is_open());
    }
}
