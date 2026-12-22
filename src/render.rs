//! Drawing a frame: pane borders and contents, tab bars, floats, the bar.
//!
//! ratatui keeps the previous frame and writes only the cells that differ, so a
//! frame where one pane changed costs one pane's worth of output. What it does not
//! do is decide *when* to draw; that is the event loop's job (draw on change only).

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color as AColor, CursorShape, NamedColor};
use ratatui::Frame;
use ratatui::layout::Alignment;
use ratatui::layout::{Position, Rect as RRect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Borders, Clear};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, Mode, PaneView};
use crate::bar;
use crate::layout::{Rect, TabBar};
use crate::picker::Picker;
use crate::theme::{self, Attrs, BorderStyle, Colors, Styles, TitlePosition};

pub fn color(c: theme::Color) -> Color {
    match c {
        theme::Color::Default => Color::Reset,
        theme::Color::Indexed(i) => Color::Indexed(i),
        theme::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

/// A role's text attributes as ratatui's.
pub fn modifier(a: Attrs) -> Modifier {
    let mut m = Modifier::empty();
    for (on, bit) in [
        (a.bold, Modifier::BOLD),
        (a.dim, Modifier::DIM),
        (a.italic, Modifier::ITALIC),
        (a.underline, Modifier::UNDERLINED),
        (a.reverse, Modifier::REVERSED),
        (a.strikethrough, Modifier::CROSSED_OUT),
    ] {
        if on {
            m |= bit;
        }
    }
    m
}

/// The characters a border style draws with; `None` draws no border.
fn border_set(b: &theme::Border, style: BorderStyle) -> Option<border::Set<'_>> {
    let mut set = style_set(b, style)?;
    // A table of sides goes over whatever the style drew (R2).
    if let Some(s) = b.side_chars() {
        fn three(t: &str) -> [&str; 3] {
            let mut out = ["", "", ""];
            for (slot, (i, ch)) in out.iter_mut().zip(t.char_indices()) {
                *slot = &t[i..i + ch.len_utf8()];
            }
            out
        }
        if let Some(t) = s.top.as_deref() {
            [set.top_left, set.horizontal_top, set.top_right] = three(t);
        }
        if let Some(t) = s.bottom.as_deref() {
            [set.bottom_left, set.horizontal_bottom, set.bottom_right] = three(t);
        }
        if let Some(l) = s.left.as_deref() {
            set.vertical_left = l;
        }
        if let Some(r) = s.right.as_deref() {
            set.vertical_right = r;
        }
    }
    Some(set)
}

/// The characters a style draws with, before `border.chars`' sides.
fn style_set(b: &theme::Border, style: BorderStyle) -> Option<border::Set<'_>> {
    Some(match style {
        BorderStyle::None => return None,
        BorderStyle::Rounded => border::ROUNDED,
        BorderStyle::Plain => border::PLAIN,
        BorderStyle::Thick => border::THICK,
        BorderStyle::Double => border::DOUBLE,
        BorderStyle::Ascii => border::Set {
            top_left: "+",
            top_right: "+",
            bottom_left: "+",
            bottom_right: "+",
            vertical_left: "|",
            vertical_right: "|",
            horizontal_top: "-",
            horizontal_bottom: "-",
        },
        // A table of sides with no six-character string: plain under it.
        BorderStyle::Custom if b.six_chars().is_none() => border::PLAIN,
        BorderStyle::Custom => {
            let [tl, tr, bl, br, h, v] = b.custom_chars();
            border::Set {
                top_left: tl,
                top_right: tr,
                bottom_left: bl,
                bottom_right: br,
                vertical_left: v,
                vertical_right: v,
                horizontal_top: h,
                horizontal_bottom: h,
            }
        }
    })
}

/// A box that is always framed (a picker, a sheet, a toast): the theme's
/// overlay style (`border.overlay_style`, else `style`), rounded when that
/// is none.
fn frame_set(b: &theme::Border) -> border::Set<'_> {
    border_set(b, b.overlay()).unwrap_or(border::ROUNDED)
}

fn rrect(r: Rect) -> RRect {
    RRect::new(r.x, r.y, r.w, r.h)
}

/// The cursor the host terminal should show after this frame, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorState {
    pub shape: CursorShape,
    pub blinking: bool,
}

pub fn draw(f: &mut Frame, app: &App) -> Option<CursorState> {
    let frame = app.frame();
    let labels = app.nest_labels(&frame);
    let mut cursor = None;
    let mut overlay_cleared = false;

    // Under everything: the background, then the splash; panes cover both.
    let background = app.background();
    if let Some(art) = background {
        draw_background(f, app, app.desk_area(), art);
    }
    if let Some((area, keys)) = app.splash() {
        draw_splash(f, app, area, &keys);
    }

    for view in &frame.views {
        // Over what is under the float, under any float drawn after it.
        if view.floating {
            draw_shadow(f, app, view.outer);
        }
        // Floats and the scratchpad cover what is under them; without clearing,
        // the tiles' cells would show through wherever the float's are blank.
        if view.floating {
            match frame.overlay {
                Some(o) if o.contains(view.outer.x, view.outer.y) => {
                    if !overlay_cleared {
                        f.render_widget(Clear, rrect(o));
                        overlay_cleared = true;
                    }
                }
                _ => f.render_widget(Clear, rrect(view.outer)),
            }
        } else if background.is_some() {
            // Panes write every cell but patch its attributes: a bold or
            // reversed cell of art under one would leak into the program's.
            f.render_widget(Clear, rrect(view.outer));
        }
        let Some(pane) = app.panes.get(&view.id) else {
            continue;
        };
        // A pane whose ranma reports draws its own titles (and, filling the
        // workspace, its own frame: then there is no border here at all).
        if view.inner != view.outer {
            let title = if app.reports_from(view.id) {
                String::new()
            } else {
                app.border_title(view.id)
            };
            draw_border(f, app, view, &title);
            draw_scrollbar(f, app, view, pane);
        }
        if let Some(c) = draw_pane(f, app, view, pane) {
            cursor = Some(c);
        }
        if let Some(l) = labels.iter().find(|l| l.pane == view.id) {
            draw_nest_label(f, app, view, l);
        }
    }

    for p in &frame.peeks {
        draw_peek(f, app, p);
    }
    for e in &frame.edges {
        draw_edge(f, app, e);
    }
    for tb in &frame.tab_bars {
        draw_tab_bar(f, app, tb);
    }
    if let Some(h) = app.hint_state()
        && let Some(v) = frame.views.iter().find(|v| v.id == h.pane)
    {
        draw_hints(f, app, v, h);
    }
    if let Some(n) = app.pane_numbers() {
        for (label, id) in &n.panes {
            if label.starts_with(n.typed.as_str())
                && let Some(v) = frame.views.iter().find(|v| v.id == *id)
            {
                draw_pane_number(f, app, v, label);
            }
        }
    }
    // Where a dragged tile would land: an outline over that half of the target.
    if let Some((target, dir)) = app.drop_preview()
        && let Some(v) = frame.views.iter().find(|v| v.id == target)
    {
        let half = crate::app::drop_half(v.outer, dir);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(color(app.config.theme.colors.mode_bg)));
        f.render_widget(block, rrect(half));
    }
    if let Some(bar) = app.bar_rect() {
        draw_bar(f, app, bar);
    }
    draw_toolbars(f, app);
    if app.which_key_shown() {
        draw_which_key(f, app);
    }
    draw_tooltip(f, app, &frame);
    draw_bar_tip(f, app);
    draw_toasts(f, app);
    // The slot has the cursor while it has the keyboard. Handed to the
    // panes, it stays drawn, and the focused pane's cursor shows unless the
    // slot covers it.
    if app.settings_panel().is_some() {
        draw_settings(f, app);
    } else if app.plugin_screen().is_some() {
        draw_plugin_screen(f, app);
    }
    if app.slot_has_keys() && app.picker().is_none() {
        return None;
    }
    // Nor does the cursor of a pane under an open side bar.
    if let Some((_, at)) = cursor
        && app.bar_is_open()
        && app.bar_rect().is_some_and(|b| b.contains(at.x, at.y))
    {
        cursor = None;
    }
    if let (Some((x, y, w, h)), Some((_, at))) = (app.slot_rect(), cursor)
        && at.x >= x
        && at.x < x + w
        && at.y >= y
        && at.y < y + h
    {
        cursor = None;
    }
    if let (Some(p), Some(l)) = (app.picker(), app.sheet_layout()) {
        draw_sheet(f, app, p, &l);
        return None;
    }
    if let (Some(p), Some(_)) = (app.picker(), app.picker_layout()) {
        draw_picker(f, app, p);
        // The picker's query line has the cursor; nothing else does.
        return None;
    }
    cursor.map(|(c, _)| c)
}

/// The logo and the keys, centred as one block on the empty workspace.
/// The theme's background art over `area`, placed by `background.align`.
/// Cells the art leaves blank are not touched, so the terminal's own ground
/// (or `background_bg`) shows; colours the art does not set are the
/// background's own.
fn draw_background(f: &mut Frame, app: &App, area: Rect, art: &crate::art::Art) {
    let c = &app.config.theme.colors;
    let align = app.config.theme.background.align;
    let (fg, bg) = (c.background_fg(), c.background_bg);
    let buf = f.buffer_mut();
    if let Some(bg) = bg {
        buf.set_style(rrect(area), Style::default().bg(color(bg)));
    }
    for y in 0..area.h {
        for x in 0..area.w {
            let Some((ax, ay)) = crate::art::place(art, align, area.w, area.h, x, y) else {
                continue;
            };
            let Some(cell) = art.at(ax, ay) else {
                continue;
            };
            if cell.is_clear() || cell.ch == '\0' {
                continue;
            }
            // A wide character cut off by the edge would spill past it.
            let wide = art.at(ax + 1, ay).is_some_and(|n| n.ch == '\0');
            if wide && x + 1 >= area.w {
                continue;
            }
            let style = art_style(cell, fg, bg);
            let mut tmp = [0u8; 4];
            buf[(area.x + x, area.y + y)]
                .set_symbol(cell.ch.encode_utf8(&mut tmp))
                .set_style(style);
        }
    }
}

/// The splash with art for its logo: the art centred above the keys, in
/// its own colours (`bar_accent` where it sets none). False when they do
/// not fit, and the caller falls back.
fn draw_splash_art(
    f: &mut Frame,
    app: &App,
    area: Rect,
    art: &crate::art::Art,
    keys: &[(String, &str)],
) -> bool {
    use crate::splash::{self, Part};
    let tips = splash::tips(keys);
    let tips_w = tips.iter().map(splash::line_width).max().unwrap_or(0);
    let gap = usize::from(!tips.is_empty());
    let (w, h) = (area.w as usize, area.h as usize);
    if art.width > w || tips_w > w || art.height() + gap + tips.len() > h {
        return false;
    }
    let c = &app.config.theme.colors;
    let top = area.y + ((h - art.height() - gap - tips.len()) / 2) as u16;
    let left = area.x + ((w - art.width) / 2) as u16;
    let buf = f.buffer_mut();
    for (y, row) in art.rows.iter().enumerate() {
        for (x, cell) in row.iter().enumerate() {
            if cell.is_clear() || cell.ch == '\0' {
                continue;
            }
            let mut tmp = [0u8; 4];
            buf[(left + x as u16, top + y as u16)]
                .set_symbol(cell.ch.encode_utf8(&mut tmp))
                .set_style(art_style(cell, c.bar_accent, None));
        }
    }
    let keys_x = area.x + area.w.saturating_sub(tips_w as u16) / 2;
    let style = |p: Part| match p {
        Part::Key => Style::default()
            .fg(color(c.bar_fg))
            .add_modifier(Modifier::BOLD),
        _ => Style::default().fg(color(c.bar_dim)),
    };
    for (i, line) in tips.iter().enumerate() {
        let y = top + (art.height() + gap + i) as u16;
        let mut x = keys_x;
        for (text, part) in line {
            let room = area.right().saturating_sub(x) as usize;
            let (nx, _) = buf.set_stringn(x, y, text, room, style(*part));
            x = nx;
        }
    }
    true
}

/// An art cell's style: its own colours and attributes, `fg` and `bg` where
/// it sets none.
fn art_style(cell: &crate::art::Cell, fg: theme::Color, bg: Option<theme::Color>) -> Style {
    let mut style = Style::default().fg(color(cell.fg.unwrap_or(fg)));
    if let Some(b) = cell.bg.or(bg) {
        style = style.bg(color(b));
    }
    for (on, m) in [
        (cell.bold, Modifier::BOLD),
        (cell.dim, Modifier::DIM),
        (cell.italic, Modifier::ITALIC),
        (cell.underline, Modifier::UNDERLINED),
        (cell.reverse, Modifier::REVERSED),
    ] {
        if on {
            style = style.add_modifier(m);
        }
    }
    style
}

fn draw_splash(f: &mut Frame, app: &App, area: Rect, keys: &[(String, &str)]) {
    use crate::splash::{self, Part};
    // `splash.keys = false`: the logo (or the art) alone.
    let keys = if app.config.theme.splash.keys {
        keys
    } else {
        &[]
    };
    // The theme's art in the logo's place, the keys under it, when both fit;
    // otherwise the logo's own fallbacks (the name, then nothing).
    if let Some(art) = app.config.theme.splash_art.as_deref()
        && app.background().is_none()
        && draw_splash_art(f, app, area, art, keys)
    {
        return;
    }
    // Over a background the art is the picture: the keys alone, at the
    // bottom, where they cover the least of it.
    let under_art = app.background().is_some();
    let lines = if under_art {
        let t = splash::tips(keys);
        let fits = t.iter().map(splash::line_width).max().unwrap_or(0) <= area.w as usize
            && area.h as usize > t.len() + 1;
        if fits { t } else { Vec::new() }
    } else {
        splash::lines(area.w, area.h, keys)
    };
    if lines.is_empty() {
        return;
    }
    let c = &app.config.theme.colors;
    let style = |p: Part| match p {
        Part::Logo => Style::default().fg(color(c.bar_accent)),
        Part::Key => Style::default()
            .fg(color(c.bar_fg))
            .add_modifier(Modifier::BOLD),
        Part::Text => Style::default().fg(color(c.bar_dim)),
    };
    // The logo and the keys are each centred as a block, so the keys keep
    // one column for what they do.
    let block_x = |logo: bool| {
        let w = lines
            .iter()
            .filter(|l| l.iter().any(|(_, p)| (*p == Part::Logo) == logo))
            .map(splash::line_width)
            .max()
            .unwrap_or(0) as u16;
        area.x + area.w.saturating_sub(w) / 2
    };
    let (logo_x, keys_x) = (block_x(true), block_x(false));
    let y = if under_art {
        area.bottom().saturating_sub(lines.len() as u16 + 1)
    } else {
        area.y + area.h.saturating_sub(lines.len() as u16) / 2
    };
    let buf = f.buffer_mut();
    for (i, line) in lines.iter().enumerate() {
        let logo = line.iter().any(|(_, p)| *p == Part::Logo);
        let mut x = if logo { logo_x } else { keys_x };
        for (text, part) in line {
            let room = area.right().saturating_sub(x) as usize;
            let (nx, _) = buf.set_stringn(x, y + i as u16, text, room, style(*part));
            x = nx;
        }
    }
}

fn draw_pane(
    f: &mut Frame,
    app: &App,
    view: &PaneView,
    pane: &crate::pane::Pane,
) -> Option<(CursorState, Position)> {
    let term = pane.term.lock();
    let content = term.renderable_content();
    let rows = term.screen_lines() as i32;
    let inner = view.inner;
    // The pane's own looks over the theme, when it has any.
    let own = app.pane_theme(view.id);
    let theme = own.as_ref().unwrap_or(&app.config.theme);
    let colors = &theme.colors;
    let copy = app.copy_state().filter(|c| c.pane == view.id);
    let hit_style = Style::default()
        .fg(color(colors.search_fg))
        .bg(color(colors.search_bg));
    let current_style = Style::default()
        .fg(color(colors.search_current_fg))
        .bg(color(colors.search_current_bg));
    let selection = content.selection;
    let panes = &theme.panes;
    let palette = &theme.palette;
    // The theme's palette under the program's own changes: the colour code
    // below reads one table either way, and pays nothing without a palette.
    let merged;
    let table = if palette.is_empty() {
        content.colors
    } else {
        merged = under(palette, content.colors);
        &merged
    };
    let ground = if view.focused {
        panes.active_bg
    } else if view.floating {
        panes.floating_bg.or(panes.inactive_bg)
    } else {
        panes.inactive_bg
    }
    .or(palette
        .background
        .map(|theme::Hex(r, g, b)| theme::Color::Rgb(r, g, b)));
    let dim = Some(panes.dim_unfocused)
        .filter(|d| *d > 0.0 && !view.focused)
        .map(|amount| Dim {
            amount,
            host: &app.host_colors,
            ground,
        });
    let selected_style = match (colors.selection_fg, colors.selection_bg) {
        (None, None) => None,
        (fg, bg) => Some(Style {
            fg: fg.map(color),
            bg: bg.map(color),
            ..Style::default()
        }),
    };
    let buf = f.buffer_mut();
    // The pane's ground under everything, so cells the grid does not reach
    // (a resize on its way) show it too, and the padding round the text.
    if let Some(g) = ground {
        buf.set_style(rrect(view.body()), Style::default().bg(color(g)));
    }

    for indexed in content.display_iter {
        let line = indexed.point.line.0 + content.display_offset as i32;
        let col = indexed.point.column.0 as u16;
        if line < 0 || line >= rows || col >= inner.w || line as u16 >= inner.h {
            continue;
        }
        let cell = indexed.cell;
        // The second half of a wide character belongs to the first; ratatui
        // skips it when diffing because the first cell's symbol is two wide.
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let Some(out) = buf.cell_mut(Position::new(inner.x + col, inner.y + line as u16)) else {
            continue;
        };
        if cell
            .flags
            .intersects(Flags::HIDDEN | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            out.set_char(' ');
        } else if let Some(extra) = cell.zerowidth() {
            let cols = if cell.flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            out.set_symbol(&fitted(display_char(cell.c), extra, cols));
        } else {
            out.set_char(display_char(cell.c));
        }
        let mut bg = term_color(cell.bg, table);
        // The program left the default background: the theme's ground, if any.
        if let (Color::Reset, Some(g)) = (bg, ground) {
            bg = color(g);
        }
        let mut style = Style {
            fg: Some(term_color(cell.fg, table)),
            bg: Some(bg),
            add_modifier: modifiers(cell.flags),
            ..Style::default()
        };
        if let Some(d) = &dim {
            style = d.apply(style, cell, table);
        }
        let point = indexed.point;
        if let Some(c) = copy {
            if c.current.as_ref().is_some_and(|m| m.contains(&point)) {
                style = style.patch(current_style);
            } else if c.hits.iter().any(|m| m.contains(&point)) {
                style = style.patch(hit_style);
            }
        }
        if selection.is_some_and(|sel| sel.contains(point)) {
            style = match selected_style {
                Some(sel) => style.patch(sel),
                None => style.add_modifier(Modifier::REVERSED),
            };
        }
        // An image placeholder names the program's id in its colour: the
        // host knows the image by ranma's id (see `graphics`). One naming an
        // image this server does not know (sent before an upgrade, or
        // never) is left blank rather than shown as another image.
        if cell.c == crate::graphics::PLACEHOLDER {
            use crate::graphics::{Fg, placeholder_id};
            let marks: &[char] = cell.zerowidth().unwrap_or(&[]);
            let fg = match cell.fg {
                AColor::Spec(c) => Fg::Rgb(c.r, c.g, c.b),
                AColor::Indexed(i) => Fg::Indexed(i),
                AColor::Named(_) => Fg::Default,
            };
            // Blank too where no terminal shows images: as text it is a
            // missing glyph, and some lose count of the columns after it.
            match placeholder_id(fg, marks)
                .filter(|_| app.host_graphics)
                .and_then(|p| app.graphics.host_id(view.id, p))
            {
                Some(h) => {
                    let mut s = String::with_capacity(12);
                    s.push(crate::graphics::PLACEHOLDER);
                    s.extend(marks.iter().take(2));
                    out.set_symbol(&s);
                    style.fg = Some(Color::Rgb((h >> 16) as u8, (h >> 8) as u8, h as u8));
                }
                None => {
                    out.set_char(' ');
                }
            }
        }
        out.set_style(style);
    }

    // The search prompt takes the pane's bottom row while it is open, or the
    // top one while the current match is on the bottom row: the newest match
    // is often there (the line just typed), and the prompt would hide it.
    if let Some(s) = copy.and_then(|c| c.search.as_ref()).filter(|s| s.editing)
        && inner.h > 0
    {
        let bottom = inner.h as i32 - 1;
        let on_bottom = copy.and_then(|c| c.current.as_ref()).is_some_and(|m| {
            let off = content.display_offset as i32;
            (m.start().line.0 + off..=m.end().line.0 + off).contains(&bottom)
        });
        let y = if on_bottom && inner.h > 1 {
            inner.y
        } else {
            inner.y + inner.h - 1
        };
        // The query scrolls in what the row has left after the `/` and the
        // verdict, to keep the caret in view.
        let verdict = if s.failed && !s.query.is_empty() {
            "   (no match)"
        } else {
            ""
        };
        let room = (inner.w as usize)
            .saturating_sub(1 + verdict.width())
            .max(1);
        let view = s.query.view(room);
        let prompt = format!(
            "{}{}{verdict}",
            if s.backward { "?" } else { "/" },
            view.text(),
        );
        let style = Style::default()
            .fg(color(colors.mode_fg))
            .bg(color(colors.mode_bg));
        // Blank the whole row first: styling it alone left the line's own
        // text showing after the query.
        buf.set_stringn(
            inner.x,
            y,
            " ".repeat(inner.w as usize),
            inner.w as usize,
            style,
        );
        buf.set_stringn(inner.x, y, &prompt, inner.w as usize, style);
        let cx = inner.x + (1 + view.caret_col as u16).min(inner.w.saturating_sub(1));
        let at = Position::new(cx, y);
        f.set_cursor_position(at);
        return Some((
            CursorState {
                shape: CursorShape::Beam,
                blinking: false,
            },
            at,
        ));
    }

    // A user mode is WM mode for its keys only: it is typed into the pane
    // (vi.lua's hjkl), so the program's cursor stays where it can be seen.
    let typing = match app.mode {
        Mode::Normal | Mode::Copy => true,
        Mode::Wm => app.user_mode_label().is_some(),
    };
    if !(view.focused && typing) {
        return None;
    }
    let c = content.cursor;
    let line = c.point.line.0 + content.display_offset as i32;
    // In copy mode the cursor is alacritty's vi cursor, shown even when the
    // program hides its own.
    let visible = (app.mode == Mode::Copy || content.mode.contains(TermMode::SHOW_CURSOR))
        && c.shape != CursorShape::Hidden
        && line >= 0
        && (line as u16) < inner.h
        && (c.point.column.0 as u16) < inner.w;
    if !visible {
        return None;
    }
    let at = Position::new(inner.x + c.point.column.0 as u16, inner.y + line as u16);
    f.set_cursor_position(at);
    Some((
        CursorState {
            shape: app.user_mode_cursor().unwrap_or(c.shape),
            blinking: term.cursor_style().blinking,
        },
        at,
    ))
}

/// A cell's character and its zero-width marks, as a symbol exactly `cols`
/// columns wide: the columns the emulator gave the cell. The host draws a
/// symbol at its own width, and ratatui's backend writes the next cell without
/// moving the cursor when the two are neighbours, so a symbol wider than its
/// cell (`❤` + VS16: one cell in alacritty_terminal, two to unicode-width and
/// the host) pushes the rest of the run one column right of where ranma's
/// buffer has it. The cells the two then disagree on are never rewritten:
/// stray text that outlives the pane's own redraws and shows over other
/// workspaces. A mark that would change the width is dropped; the rest stay.
fn fitted(c: char, marks: &[char], cols: usize) -> String {
    let mut s = String::with_capacity(8);
    s.push(c);
    s.extend(marks);
    if s.width() == cols {
        return s;
    }
    s.truncate(c.len_utf8());
    for &m in marks {
        s.push(m);
        if s.width() != cols {
            s.pop();
        }
    }
    s
}

/// A column across the strip's edge (`layout = "scrolling"`): the pane
/// drawn whole, as any pane is, into a buffer of its own size, and the part
/// on screen copied in, dimmed. A left peek shows a pane's right end, where
/// its title is not, so the title is moved into the part that shows: a peek
/// always names itself.
fn draw_peek(f: &mut Frame, app: &App, p: &crate::app::Peek) {
    use ratatui::backend::TestBackend;
    let Some(pane) = app.panes.get(&p.id) else {
        return;
    };
    let view = PaneView {
        id: p.id,
        outer: p.full,
        inner: p.full.inset_sides(app.text_insets(false)),
        focused: false,
        floating: false,
        pad: app.config.theme.panes.pad(),
    };
    let Ok(mut t) = ratatui::Terminal::new(TestBackend::new(p.full.w, p.full.h));
    let title = app.border_title(p.id);
    if t.draw(|tf| {
        if view.inner != view.outer {
            draw_border(tf, app, &view, &title);
        }
        draw_pane(tf, app, &view, pane);
    })
    .is_err()
    {
        return;
    }
    let src = t.backend().buffer();
    let ground = app
        .config
        .theme
        .panes
        .inactive_bg
        .map(color)
        .filter(|g| matches!(g, Color::Rgb(..)));
    let dim = |mut cell: ratatui::buffer::Cell| {
        let bg = match cell.bg {
            Color::Rgb(..) => Some(cell.bg),
            _ => ground,
        };
        // Halfway to its ground: the dim_unfocused mix at 0.5, whatever that
        // setting says; the faint attribute where the colours are unknown.
        match (cell.fg, bg) {
            (Color::Rgb(r, g, bl), Some(Color::Rgb(r2, g2, b2))) => {
                let mix = |a: u8, b: u8| ((a as u16 + b as u16) / 2) as u8;
                cell.fg = Color::Rgb(mix(r, r2), mix(g, g2), mix(bl, b2));
            }
            _ => cell.modifier |= Modifier::DIM,
        }
        cell
    };
    let out = f.buffer_mut();
    for y in 0..p.outer.h {
        for x in 0..p.outer.w {
            let Some(cell) = src.cell((x + p.cut_left, y)) else {
                continue;
            };
            if let Some(o) = out.cell_mut((p.outer.x + x, p.outer.y + y)) {
                *o = dim(cell.clone());
            }
        }
    }
    // The title, moved into view: right-aligned before the corner.
    if p.cut_left > 0 && view.inner.y > view.outer.y && !title.trim().is_empty() && p.outer.w > 4 {
        let text = format!(" {} ", title.trim());
        let room = p.outer.w as usize - 2;
        let text: String = text.chars().take(room).collect();
        let start = room - text.width();
        let edge = src.cell((p.full.w - 1, 0)).cloned().unwrap_or_default();
        let named = src
            .cell((2u16.min(p.full.w - 1), 0))
            .cloned()
            .unwrap_or_default();
        // Just before the corner: the top border's own line.
        let horizontal = src
            .cell((p.full.w.saturating_sub(2), 0))
            .map_or("─".to_string(), |c| c.symbol().to_string());
        let y = p.outer.y;
        for x in 0..(p.outer.w - 1) {
            if let Some(o) = out.cell_mut((p.outer.x + x, y)) {
                let mut cell = edge.clone();
                cell.set_symbol(&horizontal);
                *o = dim(cell);
            }
        }
        let style = dim(named).style();
        out.set_stringn(p.outer.x + start as u16, y, &text, room, style);
    }
}

/// An edge of the screen with more of the strip beyond it: a dotted rule
/// down it, and halfway, an arrow over how many columns are not wholly on
/// screen that way.
fn draw_edge(f: &mut Frame, app: &App, e: &crate::app::Edge) {
    let c = &app.colors();
    let ascii = app.config.theme.border.style == BorderStyle::Ascii;
    let (rule, arrow) = match (ascii, e.left) {
        (true, true) => (":", "<"),
        (true, false) => (":", ">"),
        (false, true) => ("┊", "‹"),
        (false, false) => ("┊", "›"),
    };
    let count = if e.count >= 10 {
        "+".to_string()
    } else {
        e.count.to_string()
    };
    let mid = e.y + e.h / 2;
    let buf = f.buffer_mut();
    for y in e.y..e.y + e.h {
        let Some(o) = buf.cell_mut((e.x, y)) else {
            continue;
        };
        if y + 1 == mid {
            o.set_symbol(arrow);
            o.set_fg(color(c.bar_fg));
            o.modifier = Modifier::BOLD;
        } else if y == mid {
            o.set_symbol(&count);
            o.set_fg(color(c.bar_fg));
            o.modifier = Modifier::empty();
        } else {
            o.set_symbol(rule);
            o.set_fg(color(c.bar_dim));
            o.modifier = Modifier::empty();
        }
    }
}

/// The colour at `t` (0-1) along evenly spaced stops.
fn gradient_at(stops: &[crate::hostcolors::Rgb], t: f32) -> Color {
    let n = stops.len() - 1;
    let pos = t.clamp(0.0, 1.0) * n as f32;
    let i = (pos.floor() as usize).min(n.saturating_sub(1));
    let f = pos - i as f32;
    let (a, z) = (stops[i], stops[(i + 1).min(n)]);
    let mix = |a: u8, z: u8| (a as f32 + (z as f32 - a as f32) * f).round() as u8;
    Color::Rgb(mix(a.r, z.r), mix(a.g, z.g), mix(a.b, z.b))
}

/// Recolours the cells of `r`'s edge drawn in `edge`'s colour (the border
/// and the title, not badges) along a gradient at `angle` degrees. A row
/// counts double: a cell is about twice as tall as it is wide, so 45 runs
/// corner to corner as it looks. Stops that cannot be known as RGB (an index
/// the host did not report) leave the border one colour.
fn gradient_edge(
    f: &mut Frame,
    r: crate::layout::Rect,
    drawn: crate::app::Drawn,
    edge: Color,
    stops: &[theme::Color],
    angle: u16,
    host: &crate::hostcolors::HostColors,
) {
    let rgb: Option<Vec<crate::hostcolors::Rgb>> = stops
        .iter()
        .map(|c| match *c {
            theme::Color::Rgb(r, g, b) => Some(crate::hostcolors::Rgb { r, g, b }),
            theme::Color::Indexed(i) => host.get(i as usize),
            theme::Color::Default => host.fg,
        })
        .collect();
    let Some(rgb) = rgb else {
        return;
    };
    if r.w == 0 || r.h == 0 {
        return;
    }
    let (sin, cos) = (angle as f32).to_radians().sin_cos();
    let proj = |x: f32, y: f32| x * cos + y * 2.0 * sin;
    let corners = [
        proj(0.0, 0.0),
        proj((r.w - 1) as f32, 0.0),
        proj(0.0, (r.h - 1) as f32),
        proj((r.w - 1) as f32, (r.h - 1) as f32),
    ];
    let lo = corners.iter().copied().fold(f32::MAX, f32::min);
    let hi = corners.iter().copied().fold(f32::MIN, f32::max);
    let span = (hi - lo).max(f32::EPSILON);
    let screen = f.area();
    let buf = f.buffer_mut();
    for y in r.y..r.y + r.h {
        for x in r.x..r.x + r.w {
            // Only the sides drawn: elsewhere the cell is the pane's text,
            // which may well be in the border's colour.
            let on_edge = (drawn.top && y == r.y)
                || (drawn.bottom && y == r.y + r.h - 1)
                || (drawn.left && x == r.x)
                || (drawn.right && x == r.x + r.w - 1);
            if !on_edge || x >= screen.right() || y >= screen.bottom() {
                continue;
            }
            let cell = &mut buf[(x, y)];
            if cell.fg != edge {
                continue;
            }
            let t = (proj((x - r.x) as f32, (y - r.y) as f32) - lo) / span;
            cell.set_fg(gradient_at(&rgb, t));
        }
    }
}

fn draw_border(f: &mut Frame, app: &App, view: &PaneView, title: &str) {
    let own = app.pane_theme(view.id);
    let theme = own.as_ref().unwrap_or(&app.config.theme);
    let b = &theme.border;
    let style = if view.floating { b.floating() } else { b.style };
    let Some(set) = border_set(b, style) else {
        return;
    };
    let c = &match &own {
        Some(t) => std::borrow::Cow::Borrowed(&t.colors),
        None => app.colors(),
    };
    let border = border_colour(app, view, c);
    let edge = Style::default().fg(color(border));
    // A title on the line (no ground of its own) takes the theme's
    // `title_fg_*` for its state, as a filled row does, so a quiet border can
    // carry a title that reads. A border in another colour than its state's
    // (WM mode, urgent, synced) keeps the title in that colour: it says
    // something.
    let plain = if view.focused {
        c.border_active
    } else if view.floating {
        c.border_floating
    } else {
        c.border_inactive
    };
    let title_ink = match title_state_colours(view, c) {
        (None, Some(fg)) if border == plain => edge.fg(color(fg)),
        _ => edge,
    };
    let drawn = view.drawn();
    let mut sides = Borders::NONE;
    for (on, side) in [
        (drawn.top, Borders::TOP),
        (drawn.right, Borders::RIGHT),
        (drawn.bottom, Borders::BOTTOM),
        (drawn.left, Borders::LEFT),
    ] {
        if on {
            sides |= side;
        }
    }
    let mut block = Block::default()
        .borders(sides)
        .border_set(set)
        .border_style(edge);
    let mark = if app.is_synced(view.id) { "⇉ " } else { "" };
    let badges = app.badges_of(view.id);
    if app.config.titlebar.is_some() {
        // `ranma.titlebar`'s pieces are painted over the row below.
    } else if !badges.is_empty() {
        // Plugins' badges sit after the title, each an island, and give way
        // by the handoff's ladder as the pane narrows (`screen::title_run`).
        use crate::screen::{EdgeStyle, Role};
        let shown = if b.title == TitlePosition::Off {
            ""
        } else {
            title.trim()
        };
        let (pieces, _) = crate::screen::title_run(
            !mark.is_empty(),
            "",
            shown,
            &badges,
            view.outer.w as i32 - 3,
            set.horizontal_top.chars().next().unwrap_or('─'),
        );
        let attrs = if view.focused {
            theme.styles.title_active
        } else {
            theme.styles.title
        };
        let spans: Vec<ratatui::text::Span> = pieces
            .into_iter()
            .map(|(t, st)| {
                let style = match st {
                    EdgeStyle::Title => title_ink.add_modifier(modifier(attrs)),
                    EdgeStyle::Border => edge,
                    EdgeStyle::Badge(role) => {
                        let fg = match role {
                            Role::Normal => c.toast_fg,
                            Role::Dim => c.bar_dim,
                            Role::Accent => c.bar_accent,
                            Role::Urgent => c.bar_urgent,
                        };
                        let s = Style::default().fg(color(fg));
                        if role == Role::Urgent {
                            s.add_modifier(Modifier::BOLD)
                        } else {
                            s
                        }
                    }
                };
                ratatui::text::Span::styled(t, style)
            })
            .collect();
        let line = Line::from(spans).alignment(match b.title_align {
            theme::Align::Left => Alignment::Left,
            theme::Align::Center => Alignment::Center,
            theme::Align::Right => Alignment::Right,
        });
        block = match b.title {
            TitlePosition::Bottom => block.title_bottom(line),
            _ => block.title_top(line),
        };
    } else if b.title != TitlePosition::Off && (!title.trim().is_empty() || !mark.is_empty()) {
        // The sync mark goes in front of the text, inside the format's padding.
        let text = if title.trim().is_empty() {
            format!(" {mark}")
        } else {
            let lead = title.len() - title.trim_start().len();
            format!("{}{mark}{}", &title[..lead], &title[lead..])
        };
        let attrs = if view.focused {
            theme.styles.title_active
        } else {
            theme.styles.title
        };
        let line = Line::styled(text, title_ink.add_modifier(modifier(attrs))).alignment(
            match b.title_align {
                theme::Align::Left => Alignment::Left,
                theme::Align::Center => Alignment::Center,
                theme::Align::Right => Alignment::Right,
            },
        );
        block = match b.title {
            TitlePosition::Bottom => block.title_bottom(line),
            _ => block.title_top(line),
        };
    }
    let r = view.outer;
    let mode_edge = view.focused && (matches!(app.mode, Mode::Wm | Mode::Copy) || app.latched());
    let state = state_colours(app, view, c);
    let row = title_row(view, c, b, &set, border, mode_edge, state);
    let (cut_left, cut_right) = match &row {
        Some(_) => corner_cells(view, b),
        None => (0, 0),
    };
    f.render_widget(block.clone(), rrect(r));
    // Corners on sides with no edge take the row's end cells: the title and
    // its line are laid out in the cells between them instead.
    if let Some(row) = &row
        && cut_left + cut_right > 0
        && r.w > cut_left + cut_right
    {
        let w = r.w - cut_left - cut_right;
        let area = ratatui::layout::Rect::new(0, 0, w, 1);
        let mut one = ratatui::buffer::Buffer::empty(area);
        let side = if row.y == r.y {
            Borders::TOP
        } else {
            Borders::BOTTOM
        };
        ratatui::widgets::Widget::render(block.borders(side), area, &mut one);
        let buf = f.buffer_mut();
        for i in 0..w {
            let x = r.x + cut_left + i;
            if buf.area.contains(Position::new(x, row.y)) {
                buf[(x, row.y)] = one[(i, 0)].clone();
            }
        }
    }
    // A gradient: the edge's cells, recoloured one by one. Not in WM mode,
    // whose one colour is the point.
    let stops = match (view.focused, mode_edge, view.floating) {
        // A state's one colour says what it says, as WM mode's does.
        _ if state.is_some() => None,
        (_, true, _) => None,
        (true, false, _) => c.border_active_gradient.as_deref(),
        (false, _, true) => c.border_floating_gradient.as_deref(),
        (false, _, false) => c.border_inactive_gradient.as_deref(),
    };
    if let Some(stops) = stops {
        gradient_edge(
            f,
            r,
            drawn,
            color(border),
            stops,
            b.gradient_angle,
            &app.host_colors,
        );
    }
    if let Some(row) = &row {
        let behind = color(c.background_bg.unwrap_or(theme::Color::Default));
        paint_title_row(f, view, b, &set, row, color(border), behind);
    }
    if let Some((x0, y, placed)) = app.title_placed(view) {
        let attrs = if view.focused {
            theme.styles.title_active
        } else {
            theme.styles.title
        };
        let grounds = Grounds {
            row: row.as_ref().map(|r| (r.ground, r.ink)),
            title: title_pill_colours(view, c, border, mode_edge, state),
            state: state.is_some(),
        };
        paint_pieces(f, c, &theme.styles, edge, attrs, &grounds, (x0, y), &placed);
    }
    if b.indicator == theme::Indicator::Arrows && view.focused && r.w >= 3 && r.h >= 3 {
        let buf = f.buffer_mut();
        let (mx, my) = (r.x + r.w / 2, r.y + r.h / 2);
        let mut arrows = Vec::new();
        // On the sides drawn, and not over the title's edge.
        if drawn.left {
            arrows.push((r.x, my, "▶"));
        }
        if drawn.right {
            arrows.push((r.right() - 1, my, "◀"));
        }
        if drawn.top && b.title != TitlePosition::Top {
            arrows.push((mx, r.y, "▼"));
        }
        if drawn.bottom && b.title != TitlePosition::Bottom {
            arrows.push((mx, r.bottom() - 1, "▲"));
        }
        for (x, y, a) in arrows {
            buf.set_string(x, y, a, edge);
        }
    }
}

/// The row the title is on, when it is filled (DESIGN.md, "Title bars a
/// theme can build"): the state's `title_bg_*` and `title_fg_*`. In WM mode
/// the focused pane's row takes the mode colours, when it is filled or when
/// its line is blanks (F10: otherwise the mode colour would land on the
/// title's letters only). Unset for the state, the row stays the border line
/// it was, and this is `None`.
struct TitleRow {
    y: u16,
    ground: Color,
    ink: Color,
}

/// A state's colours: the line's (and a filled row's ground), and the text
/// on that ground.
type State = Option<(theme::Color, Option<theme::Color>)>;

fn title_row(
    view: &PaneView,
    c: &Colors,
    b: &theme::Border,
    set: &border::Set<'_>,
    border: theme::Color,
    mode_edge: bool,
    state: State,
) -> Option<TitleRow> {
    // With pieces as the ground, the row itself is the line.
    if b.title_ground == theme::TitleGround::Pieces {
        return None;
    }
    let drawn = view.drawn();
    let (y, fill) = match b.title {
        TitlePosition::Top if drawn.top => (view.outer.y, set.horizontal_top),
        TitlePosition::Bottom if drawn.bottom => (view.outer.bottom() - 1, set.horizontal_bottom),
        _ => return None,
    };
    let (bg, fg) = title_state_colours(view, c);
    // A filled row takes a state's ground and text (F2).
    let (bg, fg) = match (bg, state) {
        (Some(_), Some((sbg, sfg))) => (Some(sbg), sfg.or(fg)),
        _ => (bg, fg),
    };
    let (bg, fg) = match (mode_edge, bg) {
        (true, Some(_)) => (c.mode_bg, c.mode_fg),
        (true, None) if fill.trim().is_empty() => (c.mode_bg, c.mode_fg),
        (_, Some(bg)) => (bg, fg.unwrap_or(border)),
        (_, None) => return None,
    };
    Some(TitleRow {
        y,
        ground: color(bg),
        ink: color(fg),
    })
}

/// The title's ground and ink for the pane's state, as the theme sets them.
fn title_state_colours(
    view: &PaneView,
    c: &Colors,
) -> (Option<theme::Color>, Option<theme::Color>) {
    if view.focused {
        (c.title_bg_active, c.title_fg_active)
    } else if view.floating {
        (
            c.title_bg_floating.or(c.title_bg_inactive),
            c.title_fg_floating.or(c.title_fg_inactive),
        )
    } else {
        (c.title_bg_inactive, c.title_fg_inactive)
    }
}

/// The title pill's ground and ink (`title_ground = "pieces"`): the state's
/// `title_bg_*`, or the mode's colours on the focused pane in WM mode; none
/// when the state has no ground, and the title stands on the line.
fn title_pill_colours(
    view: &PaneView,
    c: &Colors,
    border: theme::Color,
    mode_edge: bool,
    state: State,
) -> Option<(Color, Color)> {
    let (bg, fg) = title_state_colours(view, c);
    let bg = bg?;
    let (bg, fg) = match state {
        Some((sbg, sfg)) => (sbg, sfg.or(fg)),
        None => (bg, fg),
    };
    Some(if mode_edge {
        (color(c.mode_bg), color(c.mode_fg))
    } else {
        (color(bg), color(fg.unwrap_or(border)))
    })
}

/// A float's shadow (`floating.shadow`, card c440): the column right of it
/// and the row below it, each offset by one, as a desktop window's casts.
/// `shade` darkens the cells there, halfway to `colors.shadow` (the faint
/// attribute when that or the cell's colours are unknown); `char` draws `░`
/// over them.
fn draw_shadow(f: &mut Frame, app: &App, r: crate::layout::Rect) {
    use crate::theme::Shadow;
    let theme = &app.config.theme;
    let mode = theme.floating.shadow;
    if mode == Shadow::Off || r.w == 0 || r.h == 0 {
        return;
    }
    let shade = theme.colors.shadow.map(color);
    let ink = shade.unwrap_or(color(theme.colors.bar_dim));
    let buf = f.buffer_mut();
    let area = buf.area;
    let cells = (r.y + 1..=r.bottom())
        .map(|y| (r.right(), y))
        .chain((r.x + 1..r.right()).map(|x| (x, r.bottom())));
    for (x, y) in cells {
        if x >= area.right() || y >= area.bottom() {
            continue;
        }
        let cell = &mut buf[(x, y)];
        match mode {
            Shadow::Char => {
                cell.set_symbol("░");
                cell.set_fg(ink);
            }
            Shadow::Shade => match (shade, cell.fg, cell.bg) {
                (Some(Color::Rgb(sr, sg, sb)), fg, bg) => {
                    let half = |c: Color| match c {
                        Color::Rgb(r, g, b) => Color::Rgb(
                            ((r as u16 + sr as u16) / 2) as u8,
                            ((g as u16 + sg as u16) / 2) as u8,
                            ((b as u16 + sb as u16) / 2) as u8,
                        ),
                        _ => Color::Rgb(sr, sg, sb),
                    };
                    cell.set_fg(half(fg));
                    cell.set_bg(half(bg));
                }
                _ => {
                    cell.modifier |= Modifier::DIM;
                }
            },
            Shadow::Off => {}
        }
    }
}

/// The colour of a pane's border now. In WM mode (or with a latched
/// modifier) the focused border takes the mode colour, so it is obvious which
/// pane the next action applies to.
fn border_colour(app: &App, view: &PaneView, c: &Colors) -> theme::Color {
    if let Some((line, _)) = state_colours(app, view, c) {
        return line;
    }
    match (view.focused, app.mode, view.floating) {
        (true, Mode::Wm | Mode::Copy, _) => c.mode_bg,
        (true, Mode::Normal, _) if app.latched() => c.mode_bg,
        (true, Mode::Normal, _) => c.border_active,
        (false, _, true) => c.border_floating,
        (false, _, false) => c.border_inactive,
    }
}

/// The colours of the first state that applies to the pane and that the
/// theme colours (DESIGN.md, F3): urgent, synced, zoomed, scrolled back.
/// None in WM mode on the focused pane, whose one colour comes first.
fn state_colours(
    app: &App,
    view: &PaneView,
    c: &Colors,
) -> Option<(theme::Color, Option<theme::Color>)> {
    if view.focused && (matches!(app.mode, Mode::Wm | Mode::Copy) || app.latched()) {
        return None;
    }
    let scrolled = || {
        app.panes
            .get(&view.id)
            .is_some_and(|p| p.term.lock().grid().display_offset() > 0)
    };
    [
        (c.state_urgent, c.state_urgent_fg, app.is_urgent(view.id)),
        (c.state_synced, c.state_synced_fg, app.is_synced(view.id)),
        (c.state_zoomed, c.state_zoomed_fg, app.is_zoomed(view.id)),
    ]
    .into_iter()
    .find_map(|(bg, fg, on)| bg.filter(|_| on).map(|bg| (bg, fg)))
    .or_else(|| {
        c.state_scrolled
            .filter(|_| scrolled())
            .map(|bg| (bg, c.state_scrolled_fg))
    })
}

/// Where a pane's title row is and how much of it the title may use: its
/// row, its first cell and its width, between the side edges and a filled
/// row's corners. What the drawing and a click on a title piece both go by.
pub(crate) fn title_span(app: &App, view: &PaneView) -> Option<(u16, u16, u16)> {
    let own = app.pane_theme(view.id);
    let theme = own.as_ref().unwrap_or(&app.config.theme);
    let b = &theme.border;
    let style = if view.floating { b.floating() } else { b.style };
    let set = border_set(b, style)?;
    let c = &match &own {
        Some(t) => std::borrow::Cow::Borrowed(&t.colors),
        None => app.colors(),
    };
    let drawn = view.drawn();
    let o = view.outer;
    let y = match b.title {
        TitlePosition::Top if drawn.top => o.y,
        TitlePosition::Bottom if drawn.bottom => o.bottom() - 1,
        _ => return None,
    };
    let mode_edge = view.focused && (matches!(app.mode, Mode::Wm | Mode::Copy) || app.latched());
    let border = border_colour(app, view, c);
    let state = state_colours(app, view, c);
    let (cl, cr) = match title_row(view, c, b, &set, border, mode_edge, state) {
        Some(_) => corner_cells(view, b),
        None => (0, 0),
    };
    let x0 = o.x + u16::from(drawn.left) + cl;
    let x1 = o.right().saturating_sub(u16::from(drawn.right) + cr);
    Some((y, x0, x1.saturating_sub(x0)))
}

/// A badge's colour, by its role, as plugins mark panes.
fn badge_style(c: &Colors, role: crate::screen::Role) -> Style {
    use crate::screen::Role;
    let fg = match role {
        Role::Normal => c.toast_fg,
        Role::Dim => c.bar_dim,
        Role::Accent => c.bar_accent,
        Role::Urgent => c.bar_urgent,
    };
    let s = Style::default().fg(color(fg));
    if role == Role::Urgent {
        s.add_modifier(Modifier::BOLD)
    } else {
        s
    }
}

/// The grounds a title row's spans may stand on: the filled row's (ground,
/// ink), and the title pill's.
struct Grounds {
    row: Option<(Color, Color)>,
    title: Option<(Color, Color)>,
    /// The ground is a state's: badges take its ink, since a badge in its
    /// role's colour (urgent on an urgent ground) would vanish.
    state: bool,
}

/// `ranma.titlebar`'s pieces, placed, over the row. A span on the line takes
/// the row's ground (and, for the title and the line, its ink) when the row
/// is filled; on the title's ground, the title pill's; on a role's, the
/// role's, with the role's ink. A cap is its ground's colour on whatever
/// lies under the pill.
#[allow(clippy::too_many_arguments)]
fn paint_pieces(
    f: &mut Frame,
    c: &Colors,
    styles: &theme::Styles,
    edge: Style,
    attrs: theme::Attrs,
    grounds: &Grounds,
    (x0, y): (u16, u16),
    placed: &[crate::titlebar::Placed],
) {
    use crate::titlebar::{Ground, Ink};
    let buf = f.buffer_mut();
    if y >= buf.area.bottom() {
        return;
    }
    // The ground under a span, and the ink the title and the line take there.
    let under = |g: Ground| -> (Option<Color>, Option<Color>) {
        match g {
            Ground::Line => (grounds.row.map(|r| r.0), grounds.row.map(|r| r.1)),
            Ground::Title => match grounds.title {
                Some((bg, fg)) => (Some(bg), Some(fg)),
                None => (grounds.row.map(|r| r.0), grounds.row.map(|r| r.1)),
            },
            Ground::Role(s) => {
                let st = piece_style(c, styles, s);
                (st.bg, st.fg)
            }
        }
    };
    for p in placed {
        let (ground, ink) = under(p.span.ground);
        let mut st = match p.span.ink {
            Ink::Title => edge.add_modifier(modifier(attrs)),
            Ink::Line => edge,
            Ink::Role(s) => piece_style(c, styles, s),
            Ink::Badge(role) => badge_style(c, role),
            Ink::Cap => Style::default(),
        };
        let badge_on_state = grounds.state
            && matches!(p.span.ink, Ink::Badge(_))
            && matches!(p.span.ground, Ground::Line | Ground::Title);
        if p.span.ink == Ink::Cap {
            // Its ground as ink, on the line's (or the row's) ground.
            if let Some(g) = ground {
                st = st.fg(g);
            }
            if let Some(r) = grounds.row {
                st = st.bg(r.0);
            }
        } else {
            if (matches!(p.span.ink, Ink::Title | Ink::Line) || badge_on_state)
                && let Some(i) = ink
            {
                st = st.fg(i);
            }
            if let Some(g) = ground {
                st = st.bg(g);
            }
        }
        let x = x0 + p.x;
        if x < buf.area.right() {
            let room = (buf.area.right() - x) as usize;
            buf.set_stringn(x, y, &p.span.text, room, st);
        }
    }
}

/// How many cells a filled row's corner glyphs take at its ends, `(left,
/// right)`: a glyph on a side with no edge takes the cell the title would
/// otherwise start (or end) in, so the row's content moves in by one.
fn corner_cells(view: &PaneView, b: &theme::Border) -> (u16, u16) {
    let d = view.drawn();
    (
        u16::from(!b.title_corner_left.is_empty() && !d.left),
        u16::from(!b.title_corner_right.is_empty() && !d.right),
    )
}

/// Paint a filled title row: its ground under the whole row, corners
/// included; the fill and text drawn in the border's colour in its ink;
/// badges keep their own colours on the new ground. A filled row has no
/// corner characters (D4): the fill takes them, or `title_corner_*` do, in
/// the row's ground over what lies behind the pane.
fn paint_title_row(
    f: &mut Frame,
    view: &PaneView,
    b: &theme::Border,
    set: &border::Set<'_>,
    row: &TitleRow,
    border: Color,
    behind: Color,
) {
    let r = view.outer;
    let drawn = view.drawn();
    let fill = if row.y == r.y {
        set.horizontal_top
    } else {
        set.horizontal_bottom
    };
    let screen = f.area();
    if row.y >= screen.bottom() || r.w == 0 {
        return;
    }
    let buf = f.buffer_mut();
    let last = r.right().min(screen.right()).saturating_sub(1);
    for x in r.x..=last {
        let cell = &mut buf[(x, row.y)];
        if (x == r.x && drawn.left) || (x == r.right() - 1 && drawn.right) {
            cell.set_symbol(fill);
            cell.set_fg(row.ink);
        } else if cell.fg == border {
            cell.set_fg(row.ink);
        }
        cell.set_bg(row.ground);
    }
    for (x, glyph) in [
        (r.x, b.title_corner_left.as_str()),
        (r.right() - 1, b.title_corner_right.as_str()),
    ] {
        if !glyph.is_empty() && x <= last {
            let cell = &mut buf[(x, row.y)];
            cell.set_symbol(glyph);
            cell.set_fg(row.ground);
            cell.set_bg(behind);
        }
    }
}

/// The compact label of a ranma this bar is not showing (see
/// `App::nest_labels`): on its pane's border, in the border's colour around
/// it, or, with no border, over the end of the pane's row on the bar's ground.
fn draw_nest_label(f: &mut Frame, app: &App, view: &PaneView, l: &crate::app::NestLabel) {
    let c = &app.config.theme.colors;
    let ground = if l.on_border {
        let edge = if view.floating {
            c.border_floating
        } else {
            c.border_inactive
        };
        Style::default().fg(color(edge))
    } else {
        Style::default().fg(color(c.bar_fg)).bg(color(c.bar_bg))
    };
    let buf = f.buffer_mut();
    let area = buf.area;
    if l.y >= area.bottom() {
        return;
    }
    let mut x = l.x;
    let mut put = |text: &str, style: Style, x: &mut u16| {
        let w = text.width() as u16;
        if *x + w <= area.right() {
            buf.set_stringn(*x, l.y, text, w as usize, style);
        }
        *x += w;
    };
    put(" ", ground, &mut x);
    for p in &l.pieces {
        let mut style = piece_style(c, &app.config.theme.styles, p.style);
        if !l.on_border && style.bg.is_none() {
            style = style.bg(color(c.bar_bg));
        }
        put(&p.text, style, &mut x);
    }
    put(" ", ground, &mut x);
}

/// Each link's label over its first cells, in the mode colours; labels that
/// no longer match what was typed are left out, and the typed part is dimmed.
fn draw_hints(f: &mut Frame, app: &App, view: &PaneView, h: &crate::app::HintState) {
    let c = &app.config.theme.colors;
    let label = Style::default()
        .fg(color(c.mode_fg))
        .bg(color(c.mode_bg))
        .add_modifier(Modifier::BOLD);
    let typed = label.add_modifier(Modifier::DIM);
    let inner = view.inner;
    let buf = f.buffer_mut();
    for (text, link) in &h.links {
        let Some(rest) = text.strip_prefix(h.typed.as_str()) else {
            continue;
        };
        let (row, col) = (link.at.0 as u16, link.at.1 as u16);
        if row >= inner.h || col >= inner.w {
            continue;
        }
        let (x, y) = (inner.x + col, inner.y + row);
        let room = (inner.w - col) as usize;
        buf.set_stringn(x, y, &h.typed, room, typed);
        let done = h.typed.chars().count() as u16;
        if done < inner.w - col {
            buf.set_stringn(x + done, y, rest, room - done as usize, label);
        }
    }
}

/// The thumb on the right border, beside the rows it stands for: where the
/// view is in the history. Drawn over the border's line in its colour, with
/// the heavy line, so it reads as part of the frame.
fn draw_scrollbar(f: &mut Frame, app: &App, view: &PaneView, pane: &crate::pane::Pane) {
    use crate::theme::Scrollbar;
    let mode = app.config.theme.panes.scrollbar;
    // On the right edge; with none, in the right padding (F12).
    let in_padding = !view.drawn().right && view.pad[1] > 0;
    if mode == Scrollbar::Off || !(view.drawn().right || in_padding) {
        return;
    }
    let (history, offset, rows) = {
        let term = pane.term.lock();
        let grid = term.grid();
        (
            grid.history_size(),
            grid.display_offset(),
            term.screen_lines(),
        )
    };
    if history == 0 || (mode == Scrollbar::Scrolled && offset == 0) {
        return;
    }
    let inner = view.inner;
    let (at, len) = theme::thumb(inner.h, rows, history, offset);
    let x = if in_padding {
        inner.right()
    } else {
        view.outer.x + view.outer.w - 1
    };
    let buf = f.buffer_mut();
    let edge = if in_padding {
        let c = app.colors();
        let colour = if view.focused {
            c.border_active
        } else {
            c.border_inactive
        };
        Style::default().fg(color(colour))
    } else {
        buf[(x, inner.y)].style()
    };
    let style = if view.floating {
        app.config.theme.border.floating()
    } else {
        app.config.theme.border.style
    };
    paint_scrollbar(
        buf,
        &app.config.theme,
        style,
        edge,
        (x, inner.y, inner.h),
        (at, len),
    );
}

/// A scrollbar in column `x`, from row `y` for `h` rows: the track (when
/// the theme draws one), then the thumb over it, `at` rows down, `len` long.
fn paint_scrollbar(
    buf: &mut ratatui::buffer::Buffer,
    theme: &theme::Theme,
    style: BorderStyle,
    edge: Style,
    (x, y0, h): (u16, u16, u16),
    (at, len): (u16, u16),
) {
    let thumb = theme.panes.scrollbar_thumb.map_or_else(
        || {
            if style == BorderStyle::Ascii {
                "#"
            } else {
                "┃"
            }
            .to_string()
        },
        |c| c.to_string(),
    );
    let ink = |c: Option<theme::Color>| match c {
        Some(c) => edge.fg(color(c)),
        None => edge,
    };
    // The track first, along the whole column, then the thumb over it.
    if let Some(track) = theme.panes.scrollbar_track {
        let track = track.to_string();
        for y in y0..y0 + h {
            buf[(x, y)]
                .set_symbol(&track)
                .set_style(ink(theme.colors.scrollbar_track));
        }
    }
    for y in y0 + at..y0 + at + len {
        buf[(x, y)]
            .set_symbol(&thumb)
            .set_style(ink(theme.colors.scrollbar_thumb));
    }
}

/// Digits five rows tall, three columns of blocks each (tmux's
/// `display-panes` font); a set bit is a filled block.
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b001, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// A pane's number in the middle of it: large when it fits (a block two cells
/// wide, so the digits look square), narrower when not, and as text in a
/// pill when the pane is too short for either. Filled cells are spaces on a
/// background, so no font has to have the glyph. The focused pane's is in
/// `border_active`, the others in the mode colour.
fn draw_pane_number(f: &mut Frame, app: &App, view: &PaneView, label: &str) {
    let c = &app.colors();
    let ink = if view.focused {
        c.border_active
    } else {
        c.mode_bg
    };
    let inner = view.inner;
    let n = label.len() as u16;
    let buf = f.buffer_mut();
    // Cells per block: two if the whole number fits so, else one.
    let fits = |px: u16| inner.h >= 5 && inner.w >= n * (3 * px + px) - px;
    let px = [2, 1].into_iter().find(|px| fits(*px));
    let Some(px) = px else {
        let text = format!(" {label} ");
        let w = text.len() as u16;
        if inner.w == 0 || inner.h == 0 {
            return;
        }
        let x = inner.x + inner.w.saturating_sub(w) / 2;
        let y = inner.y + inner.h / 2;
        let style = Style::default()
            .fg(color(c.mode_fg))
            .bg(color(ink))
            .add_modifier(Modifier::BOLD);
        buf.set_stringn(x, y, &text, inner.w as usize, style);
        return;
    };
    let width = n * 4 * px - px;
    let x0 = inner.x + (inner.w - width) / 2;
    let y0 = inner.y + (inner.h - 5) / 2;
    let filled = Style::default().bg(color(ink));
    for (i, d) in label.bytes().enumerate() {
        let glyph = DIGITS[(d - b'0') as usize];
        let gx = x0 + i as u16 * 4 * px;
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..3u16 {
                if bits & (0b100 >> col) != 0 {
                    for k in 0..px {
                        buf[(gx + col * px + k, y0 + row as u16)]
                            .set_symbol(" ")
                            .set_style(filled);
                    }
                }
            }
        }
    }
}

/// Tabs share the row equally; a click maps back the same way (see App's mouse).
fn draw_tab_bar(f: &mut Frame, app: &App, tb: &TabBar) {
    let c: &Colors = &app.config.theme.colors;
    let st = &app.config.theme.styles;
    let t = &app.config.theme.tabs;
    let faces = app.tab_faces(tb);
    let buf = f.buffer_mut();
    // A tall (touch-sized) strip: its row's background under the gaps, the
    // chips filled top to bottom, the titles on the middle row. A one-row
    // strip under tabs that do not fill it: the bar's ground between them.
    buf.set_style(rrect(tb.rect), Style::default().bg(color(c.bar_bg)));
    let mid = tb.rect.y + tb.rect.h / 2;
    let tall = tb.rect.h > 1;
    for (k, face) in faces.iter().enumerate() {
        let style = piece_style(
            c,
            st,
            if face.active {
                bar::Style::TabActive
            } else {
                bar::Style::TabInactive
            },
        );
        let width = face.x1.saturating_sub(face.x0);
        let area = RRect::new(face.x0, tb.rect.y, width, tb.rect.h);
        if tall {
            let label: String = face.text.chars().take(width as usize).collect();
            let padded = format!("{label:<w$}", w = width as usize);
            buf.set_style(area, style);
            buf.set_stringn(face.x0, mid, &padded, width as usize, style);
            continue;
        }
        // The chip's caps in its ground, on the row's.
        let cap = Style::default()
            .fg(style.bg.unwrap_or(Color::Reset))
            .bg(color(c.bar_bg));
        let mut x = face.x0;
        let mut put = |text: &str, s: Style, x: &mut u16| {
            let w = text.width() as u16;
            if *x < face.x1 {
                buf.set_stringn(*x, tb.rect.y, text, (face.x1 - *x) as usize, s);
            }
            *x += w;
        };
        put(&t.chip_left, cap, &mut x);
        put(&face.text, style, &mut x);
        put(&t.chip_right, cap, &mut x);
        if k + 1 < faces.len() && !t.separator.is_empty() {
            let sep = piece_style(c, st, bar::Style::Dim).bg(color(c.bar_bg));
            buf.set_stringn(face.x1, tb.rect.y, &t.separator, t.separator.width(), sep);
        }
    }
}

/// The toolbars: faces filled with their state's colours, the label centred
/// on the middle row (the handoff's section 01).
fn draw_toolbars(f: &mut Frame, app: &App) {
    use crate::app::ButtonState;
    let c = app.colors();
    let buf = f.buffer_mut();
    for t in app.shown_toolbars() {
        buf.set_style(
            rrect(t.placed.rect),
            Style::default().bg(color(c.toolbar_bg())),
        );
        for face in &t.faces {
            let state = app.button_state(&t.name, face.slot);
            let (fg, bg, bold) = match state {
                ButtonState::Normal => (c.button_fg(), c.button_bg(), false),
                ButtonState::Pressed => (c.button_pressed_fg(), c.button_pressed_bg(), true),
                ButtonState::Latched | ButtonState::Locked => {
                    (c.button_latched_fg(), c.button_latched_bg(), true)
                }
                ButtonState::Active => (c.button_active_fg(), c.button_active_bg(), true),
                ButtonState::Disabled => (c.button_disabled_fg(), c.button_bg(), false),
            };
            let mut style = Style::default().fg(color(fg)).bg(color(bg));
            if bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            let r = face.rect;
            buf.set_style(rrect(r), style);
            let inner = r.w.saturating_sub(2) as usize;
            let label: String = if face.label.width() > inner {
                face.label
                    .chars()
                    .take(inner.saturating_sub(1))
                    .collect::<String>()
                    + "…"
            } else {
                face.label.clone()
            };
            let lw = label.width() as u16;
            let mid = r.y + r.h / 2;
            let locked = state == ButtonState::Locked;
            let label_style = if locked && r.h == 1 {
                style.add_modifier(Modifier::UNDERLINED)
            } else {
                style
            };
            buf.set_stringn(r.x + (r.w - lw) / 2, mid, &label, inner, label_style);
            if locked && r.h >= 3 && r.w >= 4 {
                buf.set_stringn(r.x + (r.w - 4) / 2, r.bottom() - 1, "lock", 4, style);
            }
        }
    }
}

fn draw_bar(f: &mut Frame, app: &App, area: Rect) {
    let c = &app.colors();
    let st = &app.config.theme.styles;
    let base = Style::default().fg(color(c.bar_fg)).bg(color(c.bar_bg));
    // The bar owns its row: drawn over a pane (a nested ranma's bar, while an
    // outer one shows its workspaces elsewhere), nothing underneath shows.
    f.render_widget(Clear, rrect(area));
    let buf = f.buffer_mut();
    buf.set_style(rrect(area), base);
    // A large bar is three rows: the chips fill all of them, the text sits on
    // the middle one. A bar down a side has a line to a row.
    let large = area.h > 1 && app.bar_column().is_none();
    for (x, y, piece) in app.bar_cells(area) {
        let mid = area.y + y;
        let filled = matches!(
            piece.style,
            bar::Style::Mode
                | bar::Style::WsActive
                | bar::Style::TabActive
                | bar::Style::TabInactive
                | bar::Style::TabPeek
                | bar::Style::Cap
                | bar::Style::RoleCap(_)
                | bar::Style::Arrow(..)
        );
        let mut style = piece_style(c, st, piece.style);
        // These carry their own background, and so does a role with a
        // ground of its own (card c444); the rest sit on the module's ground
        // (between its caps) or the bar's.
        let own_ground = matches!(piece.style, bar::Style::Role(r) if r.bg.is_some());
        if !filled && !own_ground {
            match (piece.boxed, piece.ground.or(c.module_bg)) {
                (true, Some(ground)) => {
                    style = style.bg(color(ground));
                    // Its text in the pill's own colours for each style,
                    // where the theme gives them.
                    let on_pill = match piece.style {
                        bar::Style::Normal => c.module_fg,
                        bar::Style::Dim => c.module_dim,
                        bar::Style::Accent => c.module_accent,
                        bar::Style::Urgent => c.module_urgent,
                        // A role with no text of its own reads as plain text.
                        bar::Style::Role(r) if r.fg.is_none() => c.module_fg,
                        _ => None,
                    };
                    if let Some(fg) = on_pill {
                        style = style.fg(color(fg));
                    }
                }
                _ => style = style.bg(color(c.bar_bg)),
            }
        }
        // A workspace under the pointer, over its state's own colours.
        if piece.hover {
            if let Some(fg) = c.ws_hover_fg {
                style = style.fg(color(fg));
            }
            if let Some(bg) = c.ws_hover_bg {
                style = style.bg(color(bg));
            }
        }
        let room = area.w.saturating_sub(x);
        if filled && large {
            let w = (piece.text.width() as u16).min(room);
            buf.set_style(RRect::new(area.x + x, area.y, w, area.h), style);
        }
        // A cap or an arrow is a ground drawn as a glyph. When that ground
        // is the terminal's own ("default", no pill colour in the theme) it
        // has no colour to draw a glyph in: "default" as ink is the
        // terminal's text colour, which drew light outlines round pills that
        // have no fill. So it is blank, as the ground it stands for is.
        let ink_is_ground = matches!(
            piece.style,
            bar::Style::Cap
                | bar::Style::RoleCap(_)
                | bar::Style::Arrow(..)
                | bar::Style::ChipCap(_)
        ) && style.fg == Some(Color::Reset);
        if ink_is_ground {
            let blank = " ".repeat(piece.text.width());
            buf.set_stringn(area.x + x, mid, &blank, room as usize, style);
            continue;
        }
        buf.set_stringn(area.x + x, mid, &piece.text, room as usize, style);
    }
}

/// The which-key hint: a panel standing on the bar from its left end, where
/// ` WM ` is (hanging under a top bar; on the bottom row with none). Laid out
/// by `whichkey`, from the WM-mode binds; drawn in the theme's roles, the
/// frame in the mode colour on the toast surface (the design's handoff).
fn draw_which_key(f: &mut Frame, app: &App) {
    use crate::whichkey::{self, Role};
    let screen = f.area();
    let order = &app.config.group_order;
    let table = app.wm_table();
    // A user mode reads as a folder of its own: its keys under its name, and
    // its label for a title, since it may be entered by any key, not the leader.
    let mode = app.user_mode_label().map(str::to_lowercase);
    let groups = match app.folder_name() {
        Some(name) if table.is_empty() => whichkey::empty_folder(name),
        folder => whichkey::groups(
            table.iter().map(|(c, b)| whichkey::Entry::of(*c, b)),
            order,
            folder.or(mode.as_deref()),
            app.in_strip(),
        ),
    };
    let help = app
        .config
        .binds
        .iter()
        .find(|(_, b)| {
            matches!(
                b.action,
                crate::config::BindAction::Builtin(crate::action::Action::Help)
            )
        })
        .map(|(c, _)| whichkey::short(c));
    let crumbs: Vec<String> = std::iter::once(
        app.user_mode_label()
            .map_or_else(|| whichkey::short(&app.wm_chord()), str::to_string),
    )
    .chain(app.open_folder().iter().map(whichkey::short))
    .collect();
    let Some(p) = whichkey::layout(
        &groups,
        screen.width,
        screen.height,
        &crumbs,
        help.as_deref(),
        !app.open_folder().is_empty(),
    ) else {
        return;
    };
    let (w, h) = (p.w.min(screen.width), p.h.min(screen.height));
    // The rows the panes use: the screen less the bar.
    let column = app.bar_column();
    let beside = app.beside_bar();
    let (top, bottom) = match app.bar_rect().filter(|_| column.is_none()) {
        Some(bar) if bar.y == screen.y => (bar.bottom(), screen.bottom()),
        Some(bar) => (screen.y, bar.y),
        None => (screen.y, screen.bottom()),
    };
    let left = beside.x;
    let right = beside.right().saturating_sub(w).max(left);
    let low = bottom.saturating_sub(h).max(top);
    use crate::config::HintAt;
    let (x, y) = match app.hint_at() {
        // Standing on the bar from its left end, where the mode chip is.
        // On a side bar that end is its top: beside it, from the chip's row.
        HintAt::Bar if let Some(bar) = column => {
            let x = if bar.x < beside.x { left } else { right };
            (x, bar.y.min(low))
        }
        HintAt::Bar => (
            screen.x,
            match app.bar_rect() {
                Some(bar) if bar.y == screen.y => bar.bottom(),
                Some(bar) => bar.y.saturating_sub(p.h),
                None => screen.bottom().saturating_sub(p.h),
            },
        ),
        HintAt::TopLeft => (left, top),
        HintAt::TopRight => (right, top),
        HintAt::BottomLeft => (left, low),
        HintAt::BottomRight => (right, low),
        HintAt::Center => (
            left + beside.w.saturating_sub(w) / 2,
            (top + (bottom.saturating_sub(top).saturating_sub(h)) / 2).max(top),
        ),
    };
    let area = RRect::new(x, y, w, h);
    let c = &app.colors();
    let surface = Style::default().fg(color(c.toast_fg)).bg(color(c.toast_bg));
    f.render_widget(Clear, area);
    let mut block = Block::default().style(surface);
    let b = &app.config.theme.border;
    if let Some(set) = border_set(b, b.style) {
        block = block
            .borders(Borders::ALL)
            .border_set(set)
            .border_style(surface.fg(color(c.mode_bg)));
    }
    f.render_widget(block, area);
    let buf = f.buffer_mut();
    for (x, y, text, role) in &p.pieces {
        let style = match role {
            Role::Title | Role::KeyBase | Role::FooterKey => {
                surface.fg(color(c.mode_bg)).add_modifier(Modifier::BOLD)
            }
            Role::KeyMods => surface.fg(color(c.mode_bg)),
            Role::Heading => surface.fg(color(c.bar_accent)).add_modifier(Modifier::BOLD),
            Role::Folder => surface.fg(color(c.bar_accent)),
            Role::Empty => surface.fg(color(c.bar_dim)),
            Role::Name | Role::FooterText => surface,
        };
        let (x, y) = (area.x + x, area.y + y);
        if y < area.bottom() && x < area.right() {
            buf.set_stringn(x, y, text, (area.right() - x) as usize, style);
        }
    }
}

/// The settings panel: `crate::settings` draws it as theme roles into a grid,
/// painted here in the colours it opened with.
fn draw_settings(f: &mut Frame, app: &App) {
    let Some(st) = app.settings_panel() else {
        return;
    };
    draw_slot(f, app, &st.colors);
}

/// The slot's grid, its frame, its colours and its mouse selection.
fn draw_slot(f: &mut Frame, app: &App, colors: &Colors) {
    let Some(mut grid) = app.slot_grid() else {
        return;
    };
    unfocus_slot(app, &mut grid);
    paint_grid(f, app, &grid, colors);
    // Selected as a pane's text is: the theme's selection colours, or reversed.
    let selected = match (colors.selection_fg, colors.selection_bg) {
        (None, None) => None,
        (fg, bg) => Some(Style {
            fg: fg.map(color),
            bg: bg.map(color),
            ..Style::default()
        }),
    };
    let area = f.area();
    let buf = f.buffer_mut();
    for (y, from, to) in app.slot_selected(&grid) {
        for x in from..=to {
            if x >= area.width || y >= area.height {
                continue;
            }
            let cell = &mut buf[(area.x + x, area.y + y)];
            let style = match selected {
                Some(sel) => cell.style().patch(sel),
                None => cell.style().add_modifier(Modifier::REVERSED),
            };
            cell.set_style(style);
        }
    }
}

/// A slot that handed the keyboard to the panes draws its frame as an
/// unfocused pane's border, so where typing goes reads at a glance.
fn unfocus_slot(app: &App, grid: &mut crate::settings::Grid) {
    use crate::settings::Paint;
    if app.slot_has_keys() {
        return;
    }
    let Some((x, y, w, h)) = app.slot_rect() else {
        return;
    };
    let (gw, gh) = (grid.w, grid.h);
    let edge = |cx: u16, cy: u16| {
        (cx == x || cx + 1 == x + w) && cy >= y && cy < y + h
            || (cy == y || cy + 1 == y + h) && cx >= x && cx < x + w
    };
    for cy in y..(y + h).min(gh) {
        for cx in x..(x + w).min(gw) {
            if !edge(cx, cy) {
                continue;
            }
            if let Some(Some(cell)) = grid.cells.get_mut(cy as usize * gw as usize + cx as usize)
                && cell.fg == Paint::Role("mode_bg")
            {
                cell.fg = Paint::Role("border_inactive");
            }
        }
    }
}

/// A plugin's tooltip, anchored to its cell, never over the bar. One whose
/// pane has scrolled since is gone: its anchor moved.
fn draw_tooltip(f: &mut Frame, app: &App, frame: &crate::app::Frame) {
    use crate::settings::Lines;
    let Some((t, offset)) = &app.tooltip else {
        return;
    };
    let Some(v) = frame.views.iter().find(|v| v.id == t.pane) else {
        return;
    };
    let Some(pane) = app.panes.get(&t.pane) else {
        return;
    };
    let now = pane.term.lock().grid().display_offset();
    if now != *offset {
        return;
    }
    let y = v.inner.y as i32 + t.line + now as i32;
    let x = v.inner.x as i32 + t.col as i32;
    if y < v.inner.y as i32 || y >= v.inner.bottom() as i32 || x >= v.inner.right() as i32 {
        return;
    }
    let screen = f.area();
    let free = app.off_bar();
    let b = &app.config.theme.border;
    let lines = Lines::of(b.overlay(), b.six_chars());
    let mut grid = crate::settings::Grid::new(screen.width, screen.height);
    crate::screen::draw_tooltip(
        &mut grid,
        x,
        y,
        t.title.as_deref(),
        &t.lines,
        (free.x as i32, free.y as i32, free.w as i32, free.h as i32),
        &lines,
        b.style,
    );
    paint_grid(f, app, &grid, &app.colors());
}

/// What stands beside the bar: a module's tooltip, a message a rail has no
/// room for. On a bar that is a row, a plugin's tooltip hangs from its module.
fn draw_bar_tip(f: &mut Frame, app: &App) {
    use crate::settings::Lines;
    let screen = f.area();
    let b = &app.config.theme.border;
    let lines = Lines::of(b.overlay(), b.six_chars());
    let mut grid = crate::settings::Grid::new(screen.width, screen.height);
    if let Some(t) = app.side_tip() {
        crate::screen::draw_side_tooltip(
            &mut grid,
            app.side_tip_rect(&t),
            t.y as i32,
            app.bar_side() == Some(crate::chrome::Side::Right),
            t.title.as_deref(),
            &t.lines,
            t.border,
            &lines,
            b.overlay(),
        );
    } else if let Some((x, y, t)) = app.row_tip() {
        let free = app.off_bar();
        crate::screen::draw_tooltip(
            &mut grid,
            x as i32,
            y as i32,
            t.title.as_deref(),
            &t.lines,
            (free.x as i32, free.y as i32, free.w as i32, free.h as i32),
            &lines,
            b.overlay(),
        );
    } else {
        return;
    }
    paint_grid(f, app, &grid, &app.colors());
}

/// A plugin's screen (`ranma.screen`), floated where settings sits.
fn draw_plugin_screen(f: &mut Frame, app: &App) {
    if app.plugin_screen().is_none() {
        return;
    }
    draw_slot(f, app, &app.colors());
}

/// Paint a grid of theme roles (`crate::settings::Grid`) in these colours.
fn paint_grid(f: &mut Frame, app: &App, grid: &crate::settings::Grid, colors: &Colors) {
    use crate::settings::Paint;
    let screen = f.area();
    let roles = toml::Value::try_from(colors).ok();
    let resolve = |p: Paint| -> theme::Color {
        match p {
            Paint::Lit(c) => c,
            Paint::Role("bg" | "fg") => theme::Color::Default,
            Paint::Role(name) => roles
                .as_ref()
                .and_then(|r| r.get(name))
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse().ok())
                .unwrap_or(theme::Color::Default),
        }
    };
    let host = &app.host_colors;
    let rgb = |c: theme::Color, fallback: Option<crate::hostcolors::Rgb>| match c {
        theme::Color::Rgb(r, g, b) => Some(crate::hostcolors::Rgb { r, g, b }),
        theme::Color::Indexed(i) => host.get(i as usize),
        theme::Color::Default => fallback,
    };
    let buf = f.buffer_mut();
    for y in 0..grid.h.min(screen.height) {
        for x in 0..grid.w.min(screen.width) {
            let Some(c) = grid.get(x, y) else {
                continue;
            };
            let (fg, bg) = (resolve(c.fg), resolve(c.bg));
            let mut style = Style::default().fg(color(fg)).bg(color(bg));
            if c.fade > 0.0 {
                match (rgb(fg, host.fg), rgb(bg, host.bg)) {
                    (Some(a), Some(z)) => {
                        let mix = |a: u8, z: u8| {
                            (a as f32 + (z as f32 - a as f32) * c.fade).round() as u8
                        };
                        style = style.fg(Color::Rgb(mix(a.r, z.r), mix(a.g, z.g), mix(a.b, z.b)));
                    }
                    _ => style = style.add_modifier(Modifier::DIM),
                }
            }
            if c.bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            if c.underline {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            let mut tmp = [0u8; 4];
            buf[(screen.x + x, screen.y + y)]
                .set_symbol(c.ch.encode_utf8(&mut tmp))
                .set_style(style);
        }
    }
}

fn draw_toasts(f: &mut Frame, app: &App) {
    let theme = &app.config.theme;
    let c = &theme.colors;
    let body = Style::default().fg(color(c.toast_fg)).bg(color(c.toast_bg));
    let text = body.add_modifier(modifier(theme.styles.toast));
    for (toast, r, lines) in app.toast_layout() {
        let edge = match toast.level {
            crate::toast::Level::Normal => c.bar_accent,
            crate::toast::Level::Urgent => c.bar_urgent,
        };
        f.render_widget(Clear, rrect(r));
        // The ground inside the border only: a box-drawing line runs through
        // the middle of its cell, so a ground under the border cells shows as
        // half a row above the line and half a column beside it, a band of
        // toast_bg around the box. The border keeps what is behind it, as a
        // pane's does.
        f.render_widget(
            Block::default().style(body),
            rrect(crate::layout::Rect::new(
                r.x + 1,
                r.y + 1,
                r.w.saturating_sub(2),
                r.h.saturating_sub(2),
            )),
        );
        let block = Block::default()
            .borders(Borders::ALL)
            .border_set(frame_set(&theme.border))
            .border_style(Style::default().fg(color(edge)));
        f.render_widget(block, rrect(r));
        let buf = f.buffer_mut();
        let cols = r.w.saturating_sub(4) as usize;
        // The detail says where, not what: the bar's dim colour on the toast.
        let detail = body
            .fg(color(c.bar_dim))
            .add_modifier(modifier(theme.styles.dim));
        for (i, line) in lines.iter().enumerate() {
            let (x, y) = (r.x + 2, r.y + 1 + i as u16);
            let style = match line.part {
                crate::toast::Part::Text | crate::toast::Part::Bar => text,
                crate::toast::Part::Detail => detail,
            };
            buf.set_stringn(x, y, &line.text, cols, style);
            // What is done in the toast's edge colour, what is left dim, the
            // count after them in the text's.
            if line.part == crate::toast::Part::Bar {
                let done = body.fg(color(edge));
                let left = body.fg(color(c.bar_dim));
                for (j, ch) in line.text.chars().take(cols).enumerate() {
                    let st = match ch {
                        '█' => done,
                        '░' => left,
                        _ => continue,
                    };
                    buf[(x + j as u16, y)].set_style(st);
                }
            }
            // The icon starts the first row, in its own style over the toast's
            // ground (a role with a ground of its own keeps it).
            if i == 0
                && let Some(icon) = &toast.icon
            {
                let st = body.patch(piece_style(c, &theme.styles, icon.style));
                buf.set_stringn(x, y, &icon.text, cols, st);
            }
        }
    }
}

/// A picker as a touch sheet (the handoff's section 07): entries are faces a
/// thumb can hit, nothing is highlighted until a key moves the selection, and
/// what does not fit is counted on the bottom border.
fn draw_sheet(f: &mut Frame, app: &App, p: &Picker, l: &crate::app::SheetLayout) {
    let c = app.colors();
    f.render_widget(Clear, rrect(l.outer));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(frame_set(&app.config.theme.border))
        .border_style(Style::default().fg(color(c.mode_bg)))
        .title(Line::from(format!(" {} ", p.heading())));
    f.render_widget(block, rrect(l.outer));
    let buf = f.buffer_mut();
    let text = Style::default().fg(color(c.bar_fg));
    let dim = Style::default().fg(color(c.bar_dim));
    if let Some(q) = l.query {
        let prompt = format!("> {}", p.query);
        buf.set_stringn(q.x, q.y, &prompt, q.w as usize, text);
        if p.query.is_empty() {
            let x = q.x + prompt.width() as u16 + 1;
            buf.set_stringn(
                x,
                q.y,
                "type to filter",
                q.right().saturating_sub(x) as usize,
                dim,
            );
        }
    }
    let items = p.visible();
    let marks = items.iter().any(|it| it.current);
    let highlight = p.touched || !p.query.is_empty();
    for (i, r) in &l.faces {
        let Some(item) = items.get(*i) else {
            continue;
        };
        let selected = highlight && *i == p.selected;
        let urgent = matches!(&item.target, crate::picker::Target::Run(a) if a == "close_pane");
        let (fg, bg) = if selected {
            (c.picker_selected_fg, c.picker_selected_bg)
        } else if urgent {
            (c.bar_urgent, c.button_bg())
        } else {
            (c.button_fg(), c.button_bg())
        };
        let mut face = Style::default().fg(color(fg)).bg(color(bg));
        if selected {
            face = face.add_modifier(modifier(app.config.theme.styles.picker_selected));
        }
        buf.set_style(rrect(*r), face);
        let mid = r.y + r.h / 2;
        let detail = if l.details { item.detail.as_str() } else { "" };
        let dw = if detail.is_empty() {
            0
        } else {
            detail.width() + 1
        };
        let mark = match (marks, item.current) {
            (true, true) => "● ",
            (true, false) => "  ",
            (false, _) => "",
        };
        let label = format!("{mark}{}", item.label);
        let room = (r.w as usize).saturating_sub(2 + dw);
        let label: String = if label.width() > room {
            label
                .chars()
                .take(room.saturating_sub(1))
                .collect::<String>()
                + "…"
        } else {
            label
        };
        let style = if item.current {
            face.add_modifier(Modifier::BOLD)
        } else {
            face
        };
        buf.set_stringn(r.x + 1, mid, &label, room, style);
        if !detail.is_empty() {
            let hint = if selected {
                face
            } else {
                Style::default().fg(color(c.bar_dim)).bg(color(bg))
            };
            let x = r.right().saturating_sub(1 + detail.width() as u16);
            buf.set_stringn(x, mid, detail, detail.width(), hint);
        }
    }
    if l.more > 0 {
        let s = format!(" ▾ {} more ", l.more);
        let x = l.outer.right().saturating_sub(2 + s.width() as u16);
        buf.set_stringn(x, l.outer.bottom() - 1, &s, s.width(), text);
    }
}

fn draw_picker(f: &mut Frame, app: &App, p: &Picker) {
    use crate::pickerview::{Attr, Canvas, Fg, Glyphs, Ground};
    let Some((spec, placed)) = app.picker_placed() else {
        return;
    };
    let theme = &app.config.theme;
    let c = &theme.colors;
    let screen = f.area();
    let mut canvas = Canvas::new(screen.width, screen.height);
    let drawn = crate::pickerview::draw_at(
        &mut canvas,
        &spec,
        &Glyphs::of(theme.border.overlay(), theme.border.six_chars()),
        placed,
    );
    // The next frame scrolls a long query from where this one left it.
    p.query
        .remember_scroll(drawn.scroll + p.query_shift(&spec.query));
    let cursor_bg = picker_cursor_bg(c, &app.host_colors);
    let attrs = |a: Attr| match a {
        Attr::Plain => Modifier::empty(),
        Attr::Bold => Modifier::BOLD,
        Attr::Title => modifier(theme.styles.picker_title),
        Attr::Query => modifier(theme.styles.picker_query),
        Attr::Selected => modifier(theme.styles.picker_selected),
        Attr::Current => modifier(theme.styles.picker_current),
        Attr::Error => modifier(theme.styles.picker_error),
    };
    let buf = f.buffer_mut();
    for y in 0..canvas.h {
        for x in 0..canvas.w {
            let Some(cell) = canvas.get(x, y) else {
                continue;
            };
            let out = &mut buf[(screen.x + x, screen.y + y)];
            // The second half of a wide character: the diff skips it after
            // the first, as it does for a pane's.
            if cell.ch == '\0' {
                out.reset();
                continue;
            }
            let fg = match cell.fg {
                Fg::Blank | Fg::Text => c.picker_fg(),
                Fg::Border => c.picker_border(),
                Fg::Dim => c.picker_dim(),
                Fg::Accent => c.picker_accent(),
                Fg::Error => c.picker_error(),
            };
            let bg = match cell.ground {
                Ground::Box => color(c.picker_bg()),
                Ground::Cursor => cursor_bg,
            };
            let mut tmp = [0u8; 4];
            out.set_symbol(cell.ch.encode_utf8(&mut tmp)).set_style(
                Style::default()
                    .fg(color(fg))
                    .bg(bg)
                    .add_modifier(attrs(cell.attr)),
            );
        }
    }
    if let Some((cx, cy)) = drawn.cursor
        && cx >= 0
        && cy >= 0
    {
        f.set_cursor_position(Position::new(cx as u16, cy as u16));
    }
}

/// The selected row's ground: `picker_cursor_bg`, else the selection colour
/// mixed 22% into the box's ground in real RGB (as `dim_unfocused` mixes),
/// else, when either colour cannot be known, `border_inactive`.
fn picker_cursor_bg(c: &Colors, host: &crate::hostcolors::HostColors) -> Color {
    if let Some(set) = c.picker_cursor_bg {
        return color(set);
    }
    let rgb = |col: theme::Color, fallback| match col {
        theme::Color::Rgb(r, g, b) => Some(crate::hostcolors::Rgb { r, g, b }),
        theme::Color::Indexed(i) => host.get(i as usize),
        theme::Color::Default => fallback,
    };
    match (rgb(c.picker_selected_bg, None), rgb(c.picker_bg(), host.bg)) {
        (Some(a), Some(z)) => {
            let mix = |a: u8, z: u8| (z as f32 + (a as f32 - z as f32) * 0.22).round() as u8;
            Color::Rgb(mix(a.r, z.r), mix(a.g, z.g), mix(a.b, z.b))
        }
        _ => color(c.border_inactive),
    }
}

fn piece_style(c: &Colors, st: &Styles, s: bar::Style) -> Style {
    let fg = |col, a| Style::default().fg(color(col)).add_modifier(modifier(a));
    let filled = |f, b, a| {
        Style::default()
            .fg(color(f))
            .bg(color(b))
            .add_modifier(modifier(a))
    };
    match s {
        bar::Style::Role(r) => {
            // No text of its own: a module's plain text where it stands
            // (on its own ground, the pill's; elsewhere set where drawn).
            let text = r.fg.unwrap_or(match r.bg {
                Some(_) => c.module_fg.unwrap_or(c.bar_fg),
                None => c.bar_fg,
            });
            let s = fg(text, r.styles);
            match r.bg {
                Some(bg) => s.bg(color(bg)),
                None => s,
            }
        }
        bar::Style::Normal => fg(c.bar_fg, st.bar),
        bar::Style::Dim => fg(c.bar_dim, st.dim),
        bar::Style::Accent => fg(c.bar_accent, st.accent),
        bar::Style::Urgent => fg(c.bar_urgent, st.urgent),
        bar::Style::Mode => filled(c.mode_fg, c.mode_bg, st.mode),
        bar::Style::WsActive => filled(c.ws_active_fg, c.ws_active_bg, st.ws_active),
        bar::Style::WsOccupied => fg(c.ws_occupied, st.ws_occupied),
        bar::Style::WsEmpty => fg(c.ws_empty, st.ws_empty),
        bar::Style::WsUrgent => fg(c.ws_urgent, st.ws_urgent),
        bar::Style::WsActivity => fg(c.ws_activity(), st.ws_activity),
        // A current workspace that is not the end of the path: bold, occupied.
        bar::Style::WsHolder => fg(c.ws_occupied, st.ws_occupied).add_modifier(Modifier::BOLD),
        bar::Style::TabActive => filled(c.tab_active_fg, c.tab_active_bg, st.tab_active),
        bar::Style::TabInactive => filled(c.tab_inactive_fg, c.tab_inactive_bg, st.tab_inactive),
        bar::Style::TabPeek => filled(c.bar_dim, c.tab_inactive_bg, st.tab_inactive),
        bar::Style::WsInner(accent) => match accent {
            Some([r, g, b]) => Style::default()
                .fg(Color::Rgb(r, g, b))
                .add_modifier(modifier(st.ws_active)),
            None => fg(c.ws_active_bg, st.ws_active),
        },
        // A module's edge: its ground's colour on the bar's.
        bar::Style::Edge => fg(c.bar_edge(), Default::default()),
        bar::Style::Separator => fg(
            c.separator.unwrap_or(c.bar_dim),
            st.separator.unwrap_or(st.dim),
        ),
        bar::Style::GroupSep(own) => fg(
            own.or(c.separator).unwrap_or(c.bar_dim),
            st.separator.unwrap_or(st.dim),
        ),
        bar::Style::Arrow(from, to) => Style::default()
            .fg(color(from.unwrap_or(c.bar_bg)))
            .bg(color(to.unwrap_or(c.bar_bg))),
        bar::Style::RoleCap(r) => Style::default()
            .fg(color(r.bg.unwrap_or(c.bar_bg)))
            .bg(color(c.bar_bg)),
        bar::Style::Cap => Style::default()
            .fg(color(c.module_bg.unwrap_or(c.bar_bg)))
            .bg(color(c.bar_bg)),
        // A chip's edge: the chip's ground as text. Its own ground is the
        // module's or the bar's, set where it is drawn.
        bar::Style::ChipCap(chip) => {
            Style::default().fg(piece_style(c, st, chip.style()).bg.unwrap_or(Color::Reset))
        }
    }
}

/// What a grid cell's character looks like on screen.
///
/// alacritty_terminal stores a literal `\t` in the cell a tab starts from, so
/// that copying the text keeps the tab. Sent to the host as is, it moves the host's
/// cursor instead of drawing a cell, and whatever was on screen there before stays
/// visible. Every control character is a blank cell here.
fn display_char(c: char) -> char {
    if c.is_control() { ' ' } else { c }
}

fn modifiers(flags: Flags) -> Modifier {
    let mut m = Modifier::empty();
    if flags.contains(Flags::BOLD) {
        m |= Modifier::BOLD;
    }
    if flags.contains(Flags::ITALIC) {
        m |= Modifier::ITALIC;
    }
    if flags.contains(Flags::DIM) {
        m |= Modifier::DIM;
    }
    if flags.intersects(Flags::ALL_UNDERLINES) {
        m |= Modifier::UNDERLINED;
    }
    if flags.contains(Flags::STRIKEOUT) {
        m |= Modifier::CROSSED_OUT;
    }
    if flags.contains(Flags::INVERSE) {
        m |= Modifier::REVERSED;
    }
    m
}

/// Fading an unfocused pane's text toward its background (`panes.dim_unfocused`).
struct Dim<'a> {
    amount: f32,
    host: &'a crate::hostcolors::HostColors,
    /// The pane's ground (`panes.inactive_bg`), where the program left the
    /// default background: text fades toward it, not toward the host's.
    ground: Option<theme::Color>,
}

impl Dim<'_> {
    /// The cell's foreground mixed toward its background. Both are resolved to
    /// RGB through the pane's own palette changes and then the host's; when
    /// either is unknown (a host that did not report its colours), the
    /// terminal's faint attribute stands in.
    fn apply(
        &self,
        style: Style,
        cell: &alacritty_terminal::term::cell::Cell,
        overrides: &alacritty_terminal::term::color::Colors,
    ) -> Style {
        let (fg, bg) = if cell.flags.contains(Flags::INVERSE) {
            (cell.bg, cell.fg)
        } else {
            (cell.fg, cell.bg)
        };
        let ground = |c: AColor| -> Option<crate::hostcolors::Rgb> {
            let default_bg = matches!(c, AColor::Named(NamedColor::Background))
                && overrides[NamedColor::Background].is_none();
            match self.ground.filter(|_| default_bg)? {
                theme::Color::Rgb(r, g, b) => Some(crate::hostcolors::Rgb { r, g, b }),
                theme::Color::Indexed(i) => self.host.get(i as usize),
                theme::Color::Default => None,
            }
        };
        match (
            rgb_of(fg, overrides, self.host),
            ground(bg).or_else(|| rgb_of(bg, overrides, self.host)),
        ) {
            (Some(f), Some(b)) => {
                let mix =
                    |f: u8, b: u8| (f as f32 + (b as f32 - f as f32) * self.amount).round() as u8;
                let c = Color::Rgb(mix(f.r, b.r), mix(f.g, b.g), mix(f.b, b.b));
                if cell.flags.contains(Flags::INVERSE) {
                    style.bg(c)
                } else {
                    style.fg(c)
                }
            }
            _ => style.add_modifier(Modifier::DIM),
        }
    }
}

/// A cell colour as RGB, if it can be known: a program's own palette change
/// first, then the host's colours as asked at startup.
fn rgb_of(
    c: AColor,
    overrides: &alacritty_terminal::term::color::Colors,
    host: &crate::hostcolors::HostColors,
) -> Option<crate::hostcolors::Rgb> {
    let from = |v: alacritty_terminal::vte::ansi::Rgb| crate::hostcolors::Rgb {
        r: v.r,
        g: v.g,
        b: v.b,
    };
    let index = match c {
        AColor::Spec(rgb) => return Some(from(rgb)),
        AColor::Indexed(i) => i as usize,
        AColor::Named(n) => match n {
            NamedColor::DimBlack
            | NamedColor::DimRed
            | NamedColor::DimGreen
            | NamedColor::DimYellow
            | NamedColor::DimBlue
            | NamedColor::DimMagenta
            | NamedColor::DimCyan
            | NamedColor::DimWhite => n as usize - NamedColor::DimBlack as usize,
            NamedColor::BrightForeground | NamedColor::DimForeground => {
                NamedColor::Foreground as usize
            }
            _ => n as usize,
        },
    };
    overrides[index].map(from).or_else(|| host.get(index))
}

/// The theme's palette with a program's own colour changes over it. The
/// background is left out: it is the pane's ground (see `draw_pane`), which
/// `panes.active_bg` and `inactive_bg` win over.
fn under(
    palette: &theme::Palette,
    program: &alacritty_terminal::term::color::Colors,
) -> alacritty_terminal::term::color::Colors {
    let rgb = |theme::Hex(r, g, b)| alacritty_terminal::vte::ansi::Rgb { r, g, b };
    let mut out = *program;
    for (i, c) in palette.ansi().into_iter().enumerate() {
        if out[i].is_none() {
            out[i] = c.map(rgb);
        }
    }
    if out[NamedColor::Foreground].is_none() {
        out[NamedColor::Foreground] = palette.foreground.map(rgb);
    }
    out
}

/// A cell colour in host terms. Palette entries a program redefined (OSC 4/10/11)
/// are honoured; everything else is left to the host's palette, so panes look
/// like the rest of the user's terminal.
fn term_color(c: AColor, overrides: &alacritty_terminal::term::color::Colors) -> Color {
    match c {
        AColor::Spec(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
        AColor::Indexed(i) => match overrides[i as usize] {
            Some(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
            None => Color::Indexed(i),
        },
        AColor::Named(n) => {
            if let Some(rgb) = overrides[n] {
                return Color::Rgb(rgb.r, rgb.g, rgb.b);
            }
            let idx = n as usize;
            if idx < 16 {
                return Color::Indexed(idx as u8);
            }
            match n {
                NamedColor::DimBlack => Color::Indexed(0),
                NamedColor::DimRed => Color::Indexed(1),
                NamedColor::DimGreen => Color::Indexed(2),
                NamedColor::DimYellow => Color::Indexed(3),
                NamedColor::DimBlue => Color::Indexed(4),
                NamedColor::DimMagenta => Color::Indexed(5),
                NamedColor::DimCyan => Color::Indexed(6),
                NamedColor::DimWhite => Color::Indexed(7),
                // Foreground, Background, Cursor, and their bright/dim variants:
                // the host's own defaults.
                _ => Color::Reset,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_symbol_takes_the_columns_its_cell_has() {
        // VS16 widens to unicode-width, not to the emulator: dropped in one cell.
        assert_eq!(fitted('❤', &['\u{FE0F}'], 1), "❤");
        assert_eq!(fitted('👁', &['\u{FE0F}'], 1), "👁");
        // A cell that has the two columns keeps it.
        assert_eq!(fitted('❤', &['\u{FE0F}'], 2), "❤\u{FE0F}");
        // A mark that does not change the width stays.
        assert_eq!(fitted('e', &['\u{0301}'], 1), "e\u{0301}");
        assert_eq!(fitted('💬', &['\u{FE0F}'], 2), "💬\u{FE0F}");
    }

    /// The bug the fit is for, end to end: what the emulator makes of a
    /// heart with VS16 and the letter after it, copied cell by cell as
    /// `draw_pane` does, diffed by ratatui against an empty screen, and
    /// written the way ratatui's crossterm backend writes it (a cursor move
    /// only before a cell that is not the last one's neighbour) to a host that
    /// advances by each symbol's width. The raw symbol puts the letter a
    /// column right of the cell ranma believes it is in; the fitted one does not.
    #[test]
    fn a_vs16_emoji_in_one_cell_keeps_the_rest_of_the_row_in_place() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::index::{Column, Line, Point};
        use alacritty_terminal::term::{Config, Term};
        use ratatui::buffer::Buffer;

        struct Size;
        impl Dimensions for Size {
            fn total_lines(&self) -> usize {
                1
            }
            fn screen_lines(&self) -> usize {
                1
            }
            fn columns(&self) -> usize {
                4
            }
        }
        let mut term = Term::new(Config::default(), &Size, VoidListener);
        let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
        parser.advance(&mut term, "❤\u{FE0F}X".as_bytes());
        let heart = &term.grid()[Point::new(Line(0), Column(0))];
        assert!(!heart.flags.contains(Flags::WIDE_CHAR), "one cell");
        assert_eq!(term.grid()[Point::new(Line(0), Column(1))].c, 'X');

        // Where each symbol lands on the host: (host column, ranma's column).
        let landed = |fit: bool| {
            let area = RRect::new(0, 0, 4, 1);
            let mut buf = Buffer::empty(area);
            for col in 0..4 {
                let cell = &term.grid()[Point::new(Line(0), Column(col))];
                let out = &mut buf[(col as u16, 0)];
                match cell.zerowidth() {
                    Some(marks) if fit => out.set_symbol(&fitted(cell.c, marks, 1)),
                    Some(marks) => {
                        let s: String = std::iter::once(cell.c)
                            .chain(marks.iter().copied())
                            .collect();
                        out.set_symbol(&s)
                    }
                    None => out.set_char(cell.c),
                };
            }
            let mut host = 0u16;
            let mut last: Option<u16> = None;
            let mut out = Vec::new();
            for (x, _, c) in Buffer::empty(area).diff(&buf) {
                if last.is_none_or(|l| x != l + 1) {
                    host = x;
                }
                last = Some(x);
                if c.symbol().contains('X') {
                    out.push((host, x));
                }
                host += c.symbol().width() as u16;
            }
            out
        };
        assert_eq!(
            landed(false),
            vec![(2, 1)],
            "the bug: X drawn a column right"
        );
        assert_eq!(landed(true), vec![(1, 1)]);
    }

    /// An app on a theme of its own, in a config directory made for it.
    fn themed_app(tag: &str, theme: &str) -> (crate::app::App, std::path::PathBuf) {
        themed_app_with(tag, theme, "")
    }

    fn themed_app_with(tag: &str, theme: &str, lua: &str) -> (crate::app::App, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("ranma-render-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(dir.join("themes").join("t.toml"), theme).unwrap();
        let src = format!("ranma.set {{ theme = \"t\" }}\n{lua}");
        let config = crate::config::load_from(Some(&dir), None, Some(&src)).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        (crate::app::App::new(config, tx, 40, 10), dir)
    }

    fn rows(b: &ratatui::buffer::Buffer) -> Vec<String> {
        (0..b.area.height)
            .map(|y| {
                (0..b.area.width)
                    .map(|x| b[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    /// A toast's bar: what is done in its edge's colour, what is left dim,
    /// the count in the text's own.
    #[test]
    fn a_toast_bar_is_drawn_done_in_the_edge_colour_and_left_dim() {
        use ratatui::{Terminal, backend::TestBackend};
        let (mut app, dir) = themed_app_with(
            "toastbar",
            "[colors]\ntoast_fg = \"#ffffff\"\ntoast_bg = \"#101010\"\nbar_dim = \"#777777\"\n\
             bar_accent = \"#00aaff\"\n",
            "",
        );
        let _ = std::fs::remove_dir_all(dir);
        let id = app
            .toasts
            .push_sticky("uploading", std::time::Instant::now());
        app.toasts.set_progress(
            id,
            Some(crate::toast::Progress {
                done: 1,
                total: Some(2),
            }),
        );
        let mut t = Terminal::new(TestBackend::new(40, 10)).unwrap();
        t.draw(|f| draw_toasts(f, &app)).unwrap();
        let buf = t.backend().buffer();
        let r = app.toast_layout()[0].1;
        let row = r.y + 2;
        let cells: Vec<_> = (r.x + 2..r.right() - 2).map(|x| &buf[(x, row)]).collect();
        let first = cells[0];
        assert_eq!(first.symbol(), "█");
        assert_eq!(first.fg, Color::Rgb(0, 170, 255));
        let left = cells.iter().find(|c| c.symbol() == "░").unwrap();
        assert_eq!(left.fg, Color::Rgb(119, 119, 119));
        let pct = cells.iter().find(|c| c.symbol() == "%").unwrap();
        assert_eq!(pct.fg, Color::Rgb(255, 255, 255));
        assert!(cells.iter().all(|c| c.bg == Color::Rgb(16, 16, 16)));
    }

    /// A toast's icon takes its role's colour on the toast's ground, its
    /// detail the bar's dim colour, its text the toast's own.
    #[test]
    fn a_toast_draws_its_icon_in_its_role_and_its_detail_dim() {
        use ratatui::{Terminal, backend::TestBackend};
        let (mut app, dir) = themed_app_with(
            "toasticon",
            "[colors]\ntoast_fg = \"#ffffff\"\ntoast_bg = \"#101010\"\nbar_dim = \"#777777\"\n\
             [roles.ok]\nfg = \"#00ff00\"\n",
            "",
        );
        let _ = std::fs::remove_dir_all(dir);
        let ok = *app.config.theme.roles.get("ok").unwrap();
        app.toasts.push_rich(
            "built",
            Some(crate::toast::Icon {
                text: "✓".into(),
                style: bar::Style::Role(ok),
            }),
            Some("workspace 3".into()),
            crate::toast::Level::Normal,
            crate::toast::DEFAULT_TIMEOUT,
            std::time::Instant::now(),
        );
        let mut t = Terminal::new(TestBackend::new(40, 10)).unwrap();
        t.draw(|f| draw_toasts(f, &app)).unwrap();
        let buf = t.backend().buffer();
        let (r, _) = (app.toast_layout()[0].1, ());
        let at = |x: u16, y: u16| &buf[(x, y)];
        let tick = at(r.x + 2, r.y + 1);
        assert_eq!(tick.symbol(), "✓");
        assert_eq!(tick.fg, Color::Rgb(0, 255, 0));
        assert_eq!(tick.bg, Color::Rgb(16, 16, 16), "on the toast's ground");
        let text = at(r.x + 4, r.y + 1);
        assert_eq!(text.symbol(), "b");
        assert_eq!(text.fg, Color::Rgb(255, 255, 255));
        let detail = at(r.x + 2, r.y + 2);
        assert_eq!(detail.symbol(), "w");
        assert_eq!(detail.fg, Color::Rgb(119, 119, 119));
        // The ground is inside the border only; the border cells keep what
        // is behind them, or the ground shows as a band around the line.
        assert_eq!(at(r.x + 1, r.y + 1).bg, Color::Rgb(16, 16, 16));
        assert_eq!(at(r.x, r.y).bg, Color::Reset, "a corner");
        assert_eq!(at(r.x + 3, r.y).bg, Color::Reset, "the top line");
        assert_eq!(
            at(r.right() - 1, r.y + 1).bg,
            Color::Reset,
            "the right line"
        );
    }

    /// A cap with no ground to draw (no `module_bg`, the bar on the
    /// terminal's own background) is blank, not a glyph in the terminal's
    /// text colour; with a ground it is the glyph in that ground.
    #[test]
    fn a_cap_with_no_ground_is_blank() {
        use ratatui::{Terminal, backend::TestBackend};
        let caps = |colors: &str| {
            let theme = format!(
                "[colors]\nbar_bg = \"default\"\n{colors}\n[bar]\nmodule_left = \"(\"\nmodule_right = \")\"\n"
            );
            let (app, dir) = themed_app_with(
                "capground",
                &theme,
                r#"ranma.module("m", { render = function() return "M" end })
                   ranma.bar { left = { "m" }, center = {}, right = {} }"#,
            );
            let mut app = app;
            app.render_state_modules();
            let mut t = Terminal::new(TestBackend::new(40, 10)).unwrap();
            t.draw(|f| {
                let area = f.area();
                draw_bar(f, &app, Rect::new(0, area.height - 1, area.width, 1));
            })
            .unwrap();
            let _ = std::fs::remove_dir_all(dir);
            rows(t.backend().buffer()).last().unwrap().clone()
        };
        let bare = caps("");
        assert!(
            bare.contains("M") && !bare.contains('(') && !bare.contains(')'),
            "{bare:?}"
        );
        let filled = caps("module_bg = \"#222222\"");
        assert!(filled.contains("(") && filled.contains(")"), "{filled:?}");
    }

    /// A module's styled text on its pill takes the pill's colour for that
    /// style (`module_accent`), as plain text takes `module_fg`; off a pill,
    /// the bar's own (`bar_accent`) (card c467).
    #[test]
    fn a_modules_accent_on_a_pill_takes_module_accent() {
        use ratatui::{Terminal, backend::TestBackend};
        let draw = |colors: &str, caps: bool| {
            let bar = if caps {
                "[bar]\nmodule_left = \"(\"\nmodule_right = \")\"\n"
            } else {
                ""
            };
            let (mut app, dir) = themed_app_with(
                "accentpill",
                &format!("[colors]\nbar_accent = \"#ffffff\"\n{colors}\n{bar}"),
                r#"ranma.module("a", { render = function() return { text = "ACC", style = "accent" } end })
                   ranma.bar { left = { "a" }, center = {}, right = {} }"#,
            );
            app.render_state_modules();
            let mut t = Terminal::new(TestBackend::new(40, 10)).unwrap();
            t.draw(|f| {
                let area = f.area();
                draw_bar(f, &app, Rect::new(0, area.height - 1, area.width, 1));
            })
            .unwrap();
            let _ = std::fs::remove_dir_all(dir);
            let buf = t.backend().buffer().clone();
            let row = rows(&buf).last().unwrap().clone();
            let x = row[..row.find("ACC").unwrap()].chars().count() as u16;
            buf[(x, 9)].fg
        };
        let pill = "module_bg = \"#224466\"\nmodule_accent = \"#111111\"";
        assert_eq!(
            draw(pill, true),
            Color::Rgb(0x11, 0x11, 0x11),
            "on its pill"
        );
        // No caps, a ground all the same: a pill (card c468).
        assert_eq!(
            draw(pill, false),
            Color::Rgb(0x11, 0x11, 0x11),
            "capless, on its ground"
        );
        // No ground at all: the bar's.
        assert_eq!(
            draw("module_accent = \"#111111\"", false),
            Color::Rgb(0xff, 0xff, 0xff),
            "no pill: the bar's"
        );
        assert_eq!(
            draw("module_bg = \"#224466\"", true),
            Color::Rgb(0xff, 0xff, 0xff),
            "unset: the bar's, as before"
        );
    }

    /// A role with no `fg`: its text in its pill as plain text would be
    /// (`module_fg`), not an error (card c469).
    #[test]
    fn a_role_with_no_fg_reads_as_plain_text_on_its_pill() {
        use ratatui::{Terminal, backend::TestBackend};
        let (mut app, dir) = themed_app_with(
            "rolenofg",
            "[colors]\nmodule_fg = \"#111111\"\n[bar]\nmodule_left = \"(\"\nmodule_right = \")\"\n[roles.sys]\nbg = \"#9ccf8a\"\n",
            r#"ranma.module("m", { style = "sys", render = function() return "SYS" end })
               ranma.bar { left = { "m" }, center = {}, right = {} }"#,
        );
        app.render_state_modules();
        let mut t = Terminal::new(TestBackend::new(40, 10)).unwrap();
        t.draw(|f| {
            let area = f.area();
            draw_bar(f, &app, Rect::new(0, area.height - 1, area.width, 1));
        })
        .unwrap();
        let buf = t.backend().buffer();
        let row = rows(buf).last().unwrap().clone();
        let x = row[..row.find("SYS").unwrap()].chars().count() as u16;
        assert_eq!(buf[(x, 9)].fg, Color::Rgb(0x11, 0x11, 0x11), "{row:?}");
        assert_eq!(
            buf[(x, 9)].bg,
            Color::Rgb(0x9c, 0xcf, 0x8a),
            "on its own ground"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The blanks of a pill that is one filled chip (the mode) are in the
    /// chip's colour, as its arrow is, not the module ground's (card c474).
    #[test]
    fn a_chip_pills_blanks_take_the_chips_ground() {
        use ratatui::{Terminal, backend::TestBackend};
        let (mut app, dir) = themed_app_with(
            "chipblank",
            "[colors]\nbar_bg = \"default\"\nmodule_bg = \"#224466\"\nmode_bg = \"#e2e2e2\"\n[bar]\njoin = \"arrows\"\nmodule_padding_left = 1\nmodule_padding_right = 1\n",
            r#"ranma.bar { left = { "mode" }, center = {}, right = {} }"#,
        );
        app.mode = crate::app::Mode::Wm;
        let mut t = Terminal::new(TestBackend::new(40, 10)).unwrap();
        t.draw(|f| {
            let area = f.area();
            draw_bar(f, &app, Rect::new(0, area.height - 1, area.width, 1));
        })
        .unwrap();
        let buf = t.backend().buffer();
        let row = rows(buf).last().unwrap().clone();
        let end = row[..row.find("WM").expect("the WM chip") + 2]
            .chars()
            .count() as u16;
        // The chip ends with its own blank; the cell after it is the pill's.
        let chip = Color::Rgb(0xe2, 0xe2, 0xe2);
        for x in end..end + 2 {
            if buf[(x, 9)].symbol() == " " {
                assert_eq!(buf[(x, 9)].bg, chip, "cell {x} of {row:?}");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// With arrows the pills abut and have no caps: a module still stands
    /// on its ground (`module_bg`), its text and workspaces as much as its
    /// padding, as the arrows between them are drawn in that ground.
    #[test]
    fn an_arrow_bars_modules_stand_on_their_ground() {
        use ratatui::{Terminal, backend::TestBackend};
        let (mut app, dir) = themed_app_with(
            "arrowground",
            "[colors]\nbar_bg = \"default\"\nmodule_bg = \"#224466\"\n[bar]\njoin = \"arrows\"\n",
            r#"ranma.module("m", { render = function() return "MOD" end })
               ranma.bar { left = { "workspaces", "m" }, center = {}, right = {} }"#,
        );
        app.render_state_modules();
        let mut t = Terminal::new(TestBackend::new(40, 10)).unwrap();
        t.draw(|f| {
            let area = f.area();
            draw_bar(f, &app, Rect::new(0, area.height - 1, area.width, 1));
        })
        .unwrap();
        let buf = t.backend().buffer();
        let row = rows(buf).last().unwrap().clone();
        let at = |needle: &str| row.find(needle).map(|b| row[..b].chars().count() as u16);
        let ground = Color::Rgb(0x22, 0x44, 0x66);
        let x = at("MOD").expect("the module");
        assert_eq!(buf[(x, 9)].bg, ground, "its text on its ground: {row:?}");
        assert_eq!(buf[(x - 1, 9)].bg, ground, "and its padding");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_border_draws_only_the_edges_the_theme_names() {
        use ratatui::{Terminal, backend::TestBackend};
        let (app, dir) = themed_app(
            "edges",
            r##"
            [colors]
            border_inactive = "#090909"
            border_inactive_gradient = ["#000000", "#ffffff"]
            [border]
            edges = ["top", "left"]
            floating_edges = ["top", "right", "bottom", "left"]
            title = "top"
            indicator = "arrows"
            [border.chars]
            top = "▛▀▜"
            left = "▏"
            "##,
        );
        let outer = crate::layout::Rect::new(0, 0, 12, 4);
        let tile = PaneView {
            id: 1,
            outer,
            inner: outer.inset_sides(app.insets(false)),
            focused: false,
            floating: false,
            pad: [0; 4],
        };
        // Only the top and the left take a cell.
        assert_eq!(tile.inner, crate::layout::Rect::new(1, 1, 11, 3));
        let draw = |view: &PaneView| {
            let mut t = Terminal::new(TestBackend::new(12, 4)).unwrap();
            t.draw(|f| {
                // The pane's text, in the border's very colour: a gradient
                // must not take it for an edge.
                let text = Style::default().fg(Color::Rgb(9, 9, 9));
                for y in 0..4 {
                    f.buffer_mut().set_string(0, y, "xxxxxxxxxxxx", text);
                }
                draw_border(f, &app, view, " t ");
            })
            .unwrap();
            t.backend().buffer().clone()
        };
        let b = draw(&tile);
        let r = rows(&b);
        assert_eq!(
            r[0], "▛ t ▀▀▀▀▀▀▀▀",
            "the top's own fill, no right corner: {r:?}"
        );
        assert_eq!(r[1], "▏xxxxxxxxxxx", "{r:?}");
        assert_eq!(r[3], "▏xxxxxxxxxxx", "no bottom edge: {r:?}");
        // The right column is text, and keeps the text's colour.
        assert_eq!(b[(11, 2)].fg, Color::Rgb(9, 9, 9));
        // A float takes its own edges: all four, the style's sides under the
        // table's.
        let float = PaneView {
            inner: outer.inset_sides(app.insets(true)),
            floating: true,
            ..tile
        };
        let r = rows(&draw(&float));
        assert_eq!(r[0], "▛ t ▀▀▀▀▀▀▀▜", "{r:?}");
        assert_eq!(r[3], "╰──────────╯", "{r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_title_row_can_be_filled_and_rounded() {
        use ratatui::{Terminal, backend::TestBackend};
        let (mut app, dir) = themed_app(
            "title-row",
            r##"
            [colors]
            border_active = "#0000aa"
            border_inactive = "#000011"
            title_bg_active = "#111111"
            title_fg_active = "#eeeeee"
            mode_bg = "#ff0000"
            mode_fg = "#000000"
            background_bg = "#050505"
            [border]
            edges = ["top"]
            title_corner_left = "("
            title_corner_right = ")"
            [border.chars]
            top = "   "
            "##,
        );
        let outer = crate::layout::Rect::new(0, 0, 12, 3);
        let view = PaneView {
            id: 1,
            outer,
            inner: outer.inset_sides(app.insets(false)),
            focused: true,
            floating: false,
            pad: [0; 4],
        };
        let draw = |app: &crate::app::App, view: &PaneView| {
            let mut t = Terminal::new(TestBackend::new(12, 3)).unwrap();
            t.draw(|f| draw_border(f, app, view, " t ")).unwrap();
            t.backend().buffer().clone()
        };
        let b = draw(&app, &view);
        assert_eq!(
            rows(&b)[0],
            "( t        )",
            "the title starts after the corner"
        );
        // The whole row on the title's ground, its text in the title's ink.
        assert!((1..11).all(|x| b[(x, 0)].bg == Color::Rgb(0x11, 0x11, 0x11)));
        assert_eq!(b[(2, 0)].fg, Color::Rgb(0xee, 0xee, 0xee));
        // The corners: the row's ground as ink, over what lies behind.
        assert_eq!(b[(0, 0)].fg, Color::Rgb(0x11, 0x11, 0x11));
        assert_eq!(b[(0, 0)].bg, Color::Rgb(5, 5, 5));
        // An unfocused tile with no title_bg_inactive keeps its line.
        let quiet = PaneView {
            focused: false,
            ..view
        };
        let b = draw(&app, &quiet);
        assert_eq!(b[(5, 0)].bg, Color::Reset);
        assert_eq!(rows(&b)[0], " t          ", "no corners on a line");
        assert_eq!(b[(1, 0)].fg, Color::Rgb(0, 0, 0x11));
        // WM mode: the focused row in the mode's colours, corners too.
        app.mode = crate::app::Mode::Wm;
        let b = draw(&app, &view);
        assert_eq!(b[(5, 0)].bg, Color::Rgb(0xff, 0, 0));
        assert_eq!(b[(2, 0)].fg, Color::Rgb(0, 0, 0));
        assert_eq!(b[(11, 0)].fg, Color::Rgb(0xff, 0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn title_pieces_are_painted_on_the_row() {
        use ratatui::{Terminal, backend::TestBackend};
        let (app, dir) = themed_app_with(
            "pieces",
            r##"
            [colors]
            title_bg_inactive = "#111111"
            bar_urgent = "#ff0000"
            [border]
            edges = ["top"]
            title_corner_left = "("
            title_corner_right = ")"
            "##,
            r#"
            ranma.title_piece("close", { text = "x", style = "urgent" })
            ranma.titlebar { right = { "close" } }
            "#,
        );
        let outer = crate::layout::Rect::new(0, 0, 12, 3);
        let view = PaneView {
            id: 1,
            outer,
            inner: outer.inset_sides(app.insets(false)),
            focused: false,
            floating: false,
            pad: [0; 4],
        };
        let mut t = Terminal::new(TestBackend::new(12, 3)).unwrap();
        t.draw(|f| draw_border(f, &app, &view, "")).unwrap();
        let b = t.backend().buffer();
        // Before the right corner, in its role, on the row's ground.
        assert_eq!(
            rows(b)[0],
            "(─────────x)",
            "the style's fill, in the row's ink"
        );
        assert_eq!(b[(10, 0)].fg, Color::Rgb(0xff, 0, 0));
        assert_eq!(b[(10, 0)].bg, Color::Rgb(0x11, 0x11, 0x11));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pill_is_drawn_in_its_roles_ground() {
        use ratatui::{Terminal, backend::TestBackend};
        let (app, dir) = themed_app_with(
            "pill",
            r##"
            [colors]
            border_inactive = "#000011"
            [border]
            title_ground = "pieces"
            [roles.btn]
            fg = "#eeeeee"
            bg = "#222222"
            left = "<"
            right = ">"
            "##,
            r#"
            ranma.title_piece("x", { text = "X" })
            ranma.titlebar { right = { { "x", style = "btn" } } }
            "#,
        );
        let outer = crate::layout::Rect::new(0, 0, 12, 3);
        let view = PaneView {
            id: 1,
            outer,
            inner: outer.inset_sides(app.insets(false)),
            focused: false,
            floating: false,
            pad: [0; 4],
        };
        let mut t = Terminal::new(TestBackend::new(12, 3)).unwrap();
        t.draw(|f| draw_border(f, &app, &view, "")).unwrap();
        let b = t.backend().buffer();
        assert_eq!(rows(b)[0], "╭───────<X>╮");
        // The caps in the role's ground, on the line; the piece on it, in
        // its own style (normal: bar_fg), as a module in a group keeps its.
        assert_eq!(b[(8, 0)].fg, Color::Rgb(0x22, 0x22, 0x22));
        assert_eq!(b[(8, 0)].bg, Color::Reset);
        assert_eq!(b[(9, 0)].fg, Color::Rgb(0xcd, 0xd6, 0xf4));
        assert_eq!(b[(9, 0)].bg, Color::Rgb(0x22, 0x22, 0x22));
        // The row is not filled: the line keeps the border's colour.
        assert_eq!(b[(3, 0)].fg, Color::Rgb(0, 0, 0x11));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A title on the line takes `title_fg_*` for its state, so a quiet
    /// border can carry a title that reads; a border coloured for something
    /// else (WM mode, urgent) keeps its title in that colour.
    #[test]
    fn a_title_on_the_line_takes_title_fg() {
        use ratatui::{Terminal, backend::TestBackend};
        let (mut app, dir) = themed_app(
            "title-ink",
            r##"
            [colors]
            border_active = "#0000aa"
            border_inactive = "#000011"
            title_fg_active = "#eeeeee"
            title_fg_inactive = "#888888"
            mode_bg = "#ff0000"
            "##,
        );
        let outer = crate::layout::Rect::new(0, 0, 12, 3);
        let inner = outer.inset_sides(app.insets(false));
        let view = |focused| PaneView {
            id: 1,
            outer,
            inner,
            focused,
            floating: false,
            pad: [0; 4],
        };
        let draw = |app: &crate::app::App, v: &PaneView| {
            let mut t = Terminal::new(TestBackend::new(12, 3)).unwrap();
            t.draw(|f| draw_border(f, app, v, " t ")).unwrap();
            t.backend().buffer().clone()
        };
        let title_x = (0..12)
            .find(|&x| draw(&app, &view(false))[(x, 0)].symbol() == "t")
            .expect("the title is on the top line");
        let b = draw(&app, &view(false));
        assert_eq!(b[(title_x, 0)].fg, Color::Rgb(0x88, 0x88, 0x88));
        assert_eq!(
            b[(0, 1)].fg,
            Color::Rgb(0, 0, 0x11),
            "the line keeps the border's"
        );
        let b = draw(&app, &view(true));
        assert_eq!(b[(title_x, 0)].fg, Color::Rgb(0xee, 0xee, 0xee));
        // Urgent, and WM mode: the title in the border's colour.
        app.set_states(1, true, false);
        let b = draw(&app, &view(false));
        assert_eq!(b[(title_x, 0)].fg, b[(0, 1)].fg);
        app.set_states(1, false, false);
        app.mode = crate::app::Mode::Wm;
        let b = draw(&app, &view(true));
        assert_eq!(b[(title_x, 0)].fg, Color::Rgb(0xff, 0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_states_colours_go_in_their_order_and_wm_mode_first() {
        use ratatui::{Terminal, backend::TestBackend};
        let (mut app, dir) = themed_app(
            "states",
            r##"
            [colors]
            border_inactive = "#000011"
            mode_bg = "#ff0000"
            state_synced = "#00ff00"
            title_bg_inactive = "#111111"
            "##,
        );
        let outer = crate::layout::Rect::new(0, 0, 12, 3);
        let inner = outer.inset_sides(app.insets(false));
        let view = |focused| PaneView {
            id: 1,
            outer,
            inner,
            focused,
            floating: false,
            pad: [0; 4],
        };
        let draw = |app: &crate::app::App, v: &PaneView| {
            let mut t = Terminal::new(TestBackend::new(12, 3)).unwrap();
            t.draw(|f| draw_border(f, app, v, " t ")).unwrap();
            t.backend().buffer().clone()
        };
        // Plain: the inactive line under the inactive title ground.
        let b = draw(&app, &view(false));
        assert_eq!(b[(0, 1)].fg, Color::Rgb(0, 0, 0x11));
        // Synced and urgent: urgent first, the default peach on the edges
        // and the filled row; synced loses.
        app.set_states(1, true, true);
        let b = draw(&app, &view(false));
        assert_eq!(b[(0, 1)].fg, Color::Rgb(0xfa, 0xb3, 0x87));
        assert_eq!(b[(5, 0)].bg, Color::Rgb(0xfa, 0xb3, 0x87));
        // WM mode on the focused pane: the mode's colour over any state.
        app.mode = crate::app::Mode::Wm;
        let b = draw(&app, &view(true));
        assert_eq!(b[(0, 1)].fg, Color::Rgb(0xff, 0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_draws_over_the_panes_has_a_style_of_its_own() {
        let (app, dir) = themed_app(
            "overlay",
            "[border]\nstyle = \"none\"\noverlay_style = \"thick\"\n",
        );
        let b = &app.config.theme.border;
        assert_eq!(b.overlay(), BorderStyle::Thick);
        assert_eq!(frame_set(b).top_left, "┏");
        let _ = std::fs::remove_dir_all(&dir);
        // Unset: the panes' style, rounded when that is none.
        let (app, dir) = themed_app("overlay-unset", "[border]\nstyle = \"none\"\n");
        assert_eq!(frame_set(&app.config.theme.border).top_left, "╭");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_scrollbar_takes_the_themes_thumb_and_track() {
        let (app, dir) = themed_app(
            "scrollbar",
            "[colors]\nscrollbar_thumb = \"#ff0000\"\n[panes]\nscrollbar_thumb = \"█\"\nscrollbar_track = \"│\"\n",
        );
        let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 1, 6));
        let edge = Style::default().fg(Color::Rgb(1, 1, 1));
        paint_scrollbar(
            &mut buf,
            &app.config.theme,
            BorderStyle::Rounded,
            edge,
            (0, 0, 6),
            (2, 2),
        );
        let col: String = (0..6).map(|y| buf[(0, y)].symbol().to_string()).collect();
        assert_eq!(col, "││██││");
        assert_eq!(buf[(0, 2)].fg, Color::Rgb(255, 0, 0));
        assert_eq!(
            buf[(0, 0)].fg,
            Color::Rgb(1, 1, 1),
            "the track in the edge's colour"
        );
        let _ = std::fs::remove_dir_all(&dir);
        // Unset: the heavy line, and no track.
        let (app, dir) = themed_app("scrollbar-unset", "");
        let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 1, 4));
        paint_scrollbar(
            &mut buf,
            &app.config.theme,
            BorderStyle::Rounded,
            edge,
            (0, 0, 4),
            (1, 1),
        );
        let col: String = (0..4).map(|y| buf[(0, y)].symbol().to_string()).collect();
        assert_eq!(col, " ┃  ");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_splash_can_be_art_of_the_themes_own() {
        use ratatui::{Terminal, backend::TestBackend};
        let dir = std::env::temp_dir().join(format!("ranma-render-splash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::create_dir_all(dir.join("backgrounds")).unwrap();
        std::fs::write(dir.join("backgrounds").join("cat.txt"), "/\\_/\\\n(o.o)\n").unwrap();
        let load = |theme: &str| {
            std::fs::write(dir.join("themes").join("t.toml"), theme).unwrap();
            let config =
                crate::config::load_from(Some(&dir), None, Some("ranma.set { theme = \"t\" }"))
                    .unwrap();
            let (tx, _rx) = std::sync::mpsc::channel();
            crate::app::App::new(config, tx, 40, 10)
        };
        let keys = vec![("Enter".to_string(), "a shell")];
        let draw = |app: &crate::app::App, w: u16, h: u16| {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| draw_splash(f, app, Rect::new(0, 0, w, h), &keys))
                .unwrap();
            rows(t.backend().buffer())
        };
        let app = load("[splash]\nart = \"cat\"\n");
        let r = draw(&app, 20, 6);
        assert!(r.iter().any(|l| l.contains("(o.o)")), "{r:?}");
        assert!(r.iter().any(|l| l.contains("Enter")), "{r:?}");
        // Too small for the art: the logo's own fallback, the name.
        let r = draw(&app, 20, 3);
        assert!(r.iter().any(|l| l.contains("ranma")), "{r:?}");
        // No keys: the art alone.
        let app = load("[splash]\nart = \"cat\"\nkeys = false\n");
        let r = draw(&app, 20, 6);
        assert!(!r.iter().any(|l| l.contains("Enter")), "{r:?}");
        // A name that is no art is an error at load.
        std::fs::write(
            dir.join("themes").join("t.toml"),
            "[splash]\nart = \"nope\"\n",
        )
        .unwrap();
        assert!(
            crate::config::load_from(Some(&dir), None, Some("ranma.set { theme = \"t\" }"))
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_float_casts_a_shadow_right_and_below() {
        use ratatui::{Terminal, backend::TestBackend};
        let float = crate::layout::Rect::new(1, 1, 4, 3);
        let draw = |theme: &str, tag: &str| {
            let (app, dir) = themed_app(tag, theme);
            let mut t = Terminal::new(TestBackend::new(8, 6)).unwrap();
            t.draw(|f| {
                let under = Style::default()
                    .fg(Color::Rgb(200, 200, 200))
                    .bg(Color::Rgb(100, 100, 100));
                for y in 0..6 {
                    f.buffer_mut().set_string(0, y, "xxxxxxxx", under);
                }
                draw_shadow(f, &app, float);
            })
            .unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            t.backend().buffer().clone()
        };
        let b = draw("[floating]\nshadow = \"char\"\n", "shadow-char");
        let r = rows(&b);
        // Right of it from its second row, below it from its second column.
        assert_eq!(r[1], "xxxxxxxx");
        assert_eq!(r[2], "xxxxx░xx");
        assert_eq!(r[4], "xx░░░░xx");
        let b = draw(
            "[colors]\nshadow = \"#000000\"\n[floating]\nshadow = \"shade\"\n",
            "shadow-shade",
        );
        assert_eq!(
            b[(5, 2)].bg,
            Color::Rgb(50, 50, 50),
            "halfway to the shadow"
        );
        assert_eq!(b[(5, 2)].symbol(), "x", "the text stays");
        assert_eq!(
            b[(0, 2)].bg,
            Color::Rgb(100, 100, 100),
            "only under the shadow"
        );
        // Off by default.
        let b = draw("", "shadow-off");
        assert_eq!(rows(&b)[2], "xxxxxxxx");
    }

    #[test]
    fn a_blank_row_in_wm_mode_takes_the_mode_colour() {
        use ratatui::{Terminal, backend::TestBackend};
        // F10: no title ground, a line of blanks. Without the rule only the
        // title's letters would show the mode.
        let (mut app, dir) = themed_app(
            "blank-row",
            "[colors]\nmode_bg = \"#ff0000\"\n[border]\nedges = [\"top\"]\n[border.chars]\ntop = \"   \"\n",
        );
        app.mode = crate::app::Mode::Wm;
        let outer = crate::layout::Rect::new(0, 0, 12, 3);
        let view = PaneView {
            id: 1,
            outer,
            inner: outer.inset_sides(app.insets(false)),
            focused: true,
            floating: false,
            pad: [0; 4],
        };
        let mut t = Terminal::new(TestBackend::new(12, 3)).unwrap();
        t.draw(|f| draw_border(f, &app, &view, " t ")).unwrap();
        let b = t.backend().buffer();
        assert!((0..12).all(|x| b[(x, 0)].bg == Color::Rgb(0xff, 0, 0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_gradient_runs_along_its_angle_one_colour_per_cell() {
        use crate::hostcolors::{HostColors, Rgb};
        use ratatui::{Terminal, backend::TestBackend, widgets::Block};
        let stops = [
            Rgb { r: 0, g: 0, b: 0 },
            Rgb {
                r: 200,
                g: 100,
                b: 0,
            },
        ];
        assert_eq!(gradient_at(&stops, 0.0), Color::Rgb(0, 0, 0));
        assert_eq!(gradient_at(&stops, 0.5), Color::Rgb(100, 50, 0));
        assert_eq!(gradient_at(&stops, 1.0), Color::Rgb(200, 100, 0));
        let three = [stops[0], stops[1], Rgb { r: 0, g: 0, b: 250 }];
        assert_eq!(
            gradient_at(&three, 0.5),
            Color::Rgb(200, 100, 0),
            "the middle stop"
        );

        let draw = |angle: u16| {
            let mut t = Terminal::new(TestBackend::new(11, 4)).unwrap();
            t.draw(|f| {
                let edge = Color::Rgb(9, 9, 9);
                f.render_widget(
                    Block::bordered().border_style(Style::default().fg(edge)),
                    f.area(),
                );
                let stops = [theme::Color::Rgb(0, 0, 0), theme::Color::Rgb(100, 0, 0)];
                let r = crate::layout::Rect::new(0, 0, 11, 4);
                let all = crate::app::Drawn {
                    top: true,
                    right: true,
                    bottom: true,
                    left: true,
                };
                gradient_edge(f, r, all, edge, &stops, angle, &HostColors::default());
            })
            .unwrap();
            t.backend().buffer().clone()
        };
        // 0: left to right, the same down a column.
        let b = draw(0);
        assert_eq!(b[(0, 0)].fg, Color::Rgb(0, 0, 0));
        assert_eq!(b[(10, 0)].fg, Color::Rgb(100, 0, 0));
        assert_eq!(b[(5, 0)].fg, Color::Rgb(50, 0, 0));
        assert_eq!(b[(0, 3)].fg, b[(0, 0)].fg);
        // 90: top to bottom, the same along a row.
        let b = draw(90);
        assert_eq!(b[(0, 0)].fg, Color::Rgb(0, 0, 0));
        assert_eq!(b[(0, 3)].fg, Color::Rgb(100, 0, 0));
        assert_eq!(b[(10, 0)].fg, b[(0, 0)].fg);
        // An index the host never reported: one colour, as before.
        let mut t = Terminal::new(TestBackend::new(5, 3)).unwrap();
        t.draw(|f| {
            let edge = Color::Rgb(9, 9, 9);
            f.render_widget(
                Block::bordered().border_style(Style::default().fg(edge)),
                f.area(),
            );
            let stops = [theme::Color::Indexed(1), theme::Color::Rgb(1, 1, 1)];
            gradient_edge(
                f,
                crate::layout::Rect::new(0, 0, 5, 3),
                crate::app::Drawn {
                    top: true,
                    right: true,
                    bottom: true,
                    left: true,
                },
                edge,
                &stops,
                0,
                &HostColors::default(),
            );
        })
        .unwrap();
        assert_eq!(t.backend().buffer()[(4, 0)].fg, Color::Rgb(9, 9, 9));
    }

    #[test]
    fn the_themes_palette_is_under_the_programs_own_colours() {
        use alacritty_terminal::term::color::Colors;
        use alacritty_terminal::vte::ansi::Rgb as ARgb;
        let palette = theme::Palette {
            color1: Some(theme::Hex(200, 0, 0)),
            color4: Some(theme::Hex(0, 0, 200)),
            foreground: Some(theme::Hex(9, 9, 9)),
            background: Some(theme::Hex(1, 1, 1)),
            ..Default::default()
        };
        let mut program = Colors::default();
        program[4] = Some(ARgb { r: 1, g: 2, b: 3 });
        let t = under(&palette, &program);
        assert_eq!(
            term_color(AColor::Indexed(1), &t),
            Color::Rgb(200, 0, 0),
            "the theme's red"
        );
        assert_eq!(
            term_color(AColor::Named(NamedColor::Red), &t),
            Color::Rgb(200, 0, 0),
            "by name too"
        );
        assert_eq!(
            term_color(AColor::Indexed(4), &t),
            Color::Rgb(1, 2, 3),
            "the program's own wins"
        );
        assert_eq!(
            term_color(AColor::Indexed(2), &t),
            Color::Indexed(2),
            "unset: the host's"
        );
        assert_eq!(
            term_color(AColor::Indexed(100), &t),
            Color::Indexed(100),
            "the 256 are left alone"
        );
        assert_eq!(
            term_color(AColor::Named(NamedColor::Foreground), &t),
            Color::Rgb(9, 9, 9)
        );
        // The background is the pane's ground, not a table entry.
        assert_eq!(
            term_color(AColor::Named(NamedColor::Background), &t),
            Color::Reset
        );
    }

    #[test]
    fn colours_resolve_through_the_programs_palette_then_the_hosts() {
        use crate::hostcolors::{HostColors, Rgb};
        let host = HostColors {
            fg: Some(Rgb {
                r: 200,
                g: 200,
                b: 200,
            }),
            bg: Some(Rgb { r: 0, g: 0, b: 0 }),
            palette: [Some(Rgb {
                r: 10,
                g: 20,
                b: 30,
            }); 16],
            ..Default::default()
        };
        let none = alacritty_terminal::term::color::Colors::default();
        let rgb = |c| rgb_of(c, &none, &host).map(|v| (v.r, v.g, v.b));
        assert_eq!(
            rgb(AColor::Named(NamedColor::Foreground)),
            Some((200, 200, 200))
        );
        assert_eq!(rgb(AColor::Named(NamedColor::Background)), Some((0, 0, 0)));
        assert_eq!(rgb(AColor::Named(NamedColor::DimRed)), Some((10, 20, 30)));
        assert_eq!(rgb(AColor::Indexed(196)), Some((255, 0, 0)));
        let mut own = alacritty_terminal::term::color::Colors::default();
        own[NamedColor::Foreground] = Some(alacritty_terminal::vte::ansi::Rgb { r: 1, g: 2, b: 3 });
        assert_eq!(
            rgb_of(AColor::Named(NamedColor::Foreground), &own, &host).map(|v| (v.r, v.g, v.b)),
            Some((1, 2, 3))
        );
        // A host that said nothing: unknown, so the faint attribute is used.
        assert!(
            rgb_of(
                AColor::Named(NamedColor::Foreground),
                &none,
                &HostColors::default()
            )
            .is_none()
        );
    }

    #[test]
    fn control_characters_draw_as_blanks() {
        assert_eq!(display_char('\t'), ' ');
        assert_eq!(display_char('\x1b'), ' ');
        assert_eq!(display_char('\u{7f}'), ' ');
        assert_eq!(display_char('a'), 'a');
        assert_eq!(display_char('日'), '日');
    }

    // ---- a whole frame, over a pane with a process behind it -------------------

    /// An app with one pane running `command`, drawn until its screen shows
    /// `text`; the events receiver is held for the pane's threads.
    type Live = (
        crate::app::App,
        std::sync::mpsc::Receiver<crate::pane::AppEvent>,
    );

    fn live_app(command: &str, text: &str) -> Live {
        live_app_themed(None, command, text)
    }

    /// `live_app` with this theme (TOML) in force.
    fn live_app_themed(theme: Option<&str>, command: &str, text: &str) -> Live {
        use crate::pane::AppEvent;
        let config = match theme {
            None => crate::config::load_from(None, None, None).unwrap(),
            Some(t) => {
                let dir = std::env::temp_dir().join(format!(
                    "ranma-render-live-{}-{:?}",
                    std::process::id(),
                    std::thread::current().id()
                ));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(dir.join("themes")).unwrap();
                std::fs::write(dir.join("themes").join("t.toml"), t).unwrap();
                let config =
                    crate::config::load_from(Some(&dir), None, Some("ranma.set { theme = \"t\" }"));
                std::fs::remove_dir_all(&dir).unwrap();
                config.unwrap()
            }
        };
        let (tx, events) = std::sync::mpsc::channel();
        let mut app = crate::app::App::new(config, tx, 60, 12);
        let (reply, answer) = std::sync::mpsc::channel();
        let spec = crate::ipc::OpenSpec {
            command: Some(command.into()),
            ..Default::default()
        };
        app.handle(AppEvent::Query(crate::ipc::Query::Open(spec), reply));
        answer.recv().unwrap().unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !rows(&frame(&app)).iter().any(|r| r.contains(text)) {
            assert!(std::time::Instant::now() < end, "{text:?} never drew");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        (app, events)
    }

    fn frame(app: &crate::app::App) -> ratatui::buffer::Buffer {
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();
        t.draw(|f| {
            draw(f, app);
        })
        .unwrap();
        t.backend().buffer().clone()
    }

    /// Where `needle` first starts in the frame, as (x, y).
    fn find(b: &ratatui::buffer::Buffer, needle: &str) -> (u16, u16) {
        let first = needle.chars().next().unwrap().to_string();
        for y in 0..b.area.height {
            for x in 0..b.area.width {
                let here: String = (x..(x + needle.chars().count() as u16).min(b.area.width))
                    .map(|x| b[(x, y)].symbol().to_string())
                    .collect();
                if b[(x, y)].symbol() == first && here == needle {
                    return (x, y);
                }
            }
        }
        panic!("{needle:?} not drawn:\n{}", rows(b).join("\n"));
    }

    fn act(app: &mut crate::app::App, action: &str) {
        app.handle(crate::pane::AppEvent::Action(action.parse().unwrap()));
    }

    fn type_keys(app: &mut crate::app::App, text: &str) {
        use crossterm::event::{Event, KeyCode, KeyEvent};
        for c in text.chars() {
            let code = if c == '\n' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            };
            app.handle(crate::pane::AppEvent::Input(Event::Key(KeyEvent::from(
                code,
            ))));
        }
    }

    #[test]
    fn a_panes_cells_draw_in_their_colours_and_attributes() {
        let (app, _events) = live_app(
            r"printf '\033[31mred\033[0m \033[1mbold\033[0m \033[4munder\033[0m plain'; exec cat",
            "plain",
        );
        let b = frame(&app);
        let (x, y) = find(&b, "red");
        assert_eq!(b[(x, y)].fg, Color::Indexed(1), "the program's red");
        let (x, y) = find(&b, "bold");
        assert!(b[(x, y)].modifier.contains(Modifier::BOLD));
        let (x, y) = find(&b, "under");
        assert!(b[(x, y)].modifier.contains(Modifier::UNDERLINED));
        let (x, y) = find(&b, "plain");
        assert_eq!(b[(x, y)].modifier, Modifier::empty());
    }

    #[test]
    fn a_search_lights_its_matches_and_the_current_one_apart() {
        let (mut app, _events) = live_app(r"printf 'one alpha\nalpha two'; exec cat", "alpha two");
        act(&mut app, "copy_search backward");
        type_keys(&mut app, "alpha\n");
        let b = frame(&app);
        let c = &app.config.theme.colors;
        let (x, y) = find(&b, "alpha two");
        assert_eq!(
            b[(x, y)].bg,
            color(c.search_current_bg),
            "the nearest, above the cursor"
        );
        assert_eq!(b[(x + 4, y)].bg, color(c.search_current_bg));
        assert_ne!(
            b[(x + 6, y)].bg,
            color(c.search_current_bg),
            "past the match"
        );
        let (x, y) = find(&b, "one alpha");
        assert_eq!(b[(x + 4, y)].bg, color(c.search_bg), "another match, lit");
        assert_ne!(b[(x, y)].bg, color(c.search_bg), "not a match");
    }

    #[test]
    fn hint_labels_draw_over_their_links_in_the_mode_colours() {
        let (mut app, _events) = live_app(
            "printf 'go https://a.io/x then https://b.io/y'; exec cat",
            "b.io/y",
        );
        act(&mut app, "hints");
        let b = frame(&app);
        let c = &app.config.theme.colors;
        let labels = app.hint_state().unwrap().links.clone();
        assert_eq!(labels.len(), 2);
        // Each label covers its link's first cell; the rest of the link shows.
        for (label, target) in [
            (&labels[0].0, "ttps://a.io/x"),
            (&labels[1].0, "ttps://b.io/y"),
        ] {
            let (x, y) = find(&b, target);
            let cell = &b[(x - 1, y)];
            assert_eq!(cell.symbol(), label.as_str());
            assert_eq!((cell.fg, cell.bg), (color(c.mode_fg), color(c.mode_bg)));
            assert!(cell.modifier.contains(Modifier::BOLD));
        }
    }

    #[test]
    fn each_border_style_draws_its_own_corners() {
        for (style, corner) in [
            ("[border]\nstyle = \"rounded\"", "╭"),
            ("[border]\nstyle = \"plain\"", "┌"),
            ("[border]\nstyle = \"thick\"", "┏"),
            ("[border]\nstyle = \"double\"", "╔"),
            ("[border]\nstyle = \"ascii\"", "+"),
            ("[border]\nstyle = \"custom\"\nchars = \"abcd-!\"", "a"),
        ] {
            let (app, _events) = live_app_themed(Some(style), "printf here; exec cat", "here");
            let b = frame(&app);
            let (x, y) = find(&b, "here");
            // The text's cell is inside the border: the corner is up and left.
            let at = |dx: u16, dy: u16| b[(x - dx, y - dy)].symbol().to_string();
            assert_eq!(at(1, 1), corner, "{style}:\n{}", rows(&b).join("\n"));
        }
    }

    #[test]
    fn the_scrollbar_shows_where_the_view_is_in_the_history() {
        let lines = "seq 1 60; exec cat";
        // The pane's right edge, top to bottom.
        let right_edge = |b: &ratatui::buffer::Buffer| -> String {
            let (_, y) = find(b, "60");
            let edge = (0..b.area.width)
                .rfind(|cx| !b[(*cx, y)].symbol().trim().is_empty())
                .unwrap();
            (0..b.area.height)
                .map(|cy| b[(edge, cy)].symbol().to_string())
                .collect()
        };
        let (app, _events) = live_app_themed(Some("[panes]\nscrollbar = \"on\""), lines, "60");
        assert!(
            right_edge(&frame(&app)).contains('┃'),
            "on: a thumb with history"
        );
        let (app, _events) = live_app_themed(
            Some("[border]\nstyle = \"ascii\"\n[panes]\nscrollbar = \"on\""),
            lines,
            "60",
        );
        assert!(
            right_edge(&frame(&app)).contains('#'),
            "ascii: its own thumb"
        );
        // Scrolled, the default: none while the view is at the bottom.
        let (app, _events) = live_app(lines, "60");
        assert!(!right_edge(&frame(&app)).contains('┃'));
        let (app, _events) = live_app_themed(Some("[panes]\nscrollbar = \"off\""), lines, "60");
        assert!(!right_edge(&frame(&app)).contains('┃'));
    }
}
