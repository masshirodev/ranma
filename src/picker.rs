//! The picker: a filtered list with a query line, drawn over everything.
//!
//! One component serves the pane switcher, the session switcher, the palette
//! and the prompts (rename a session). The logic is here and pure; drawing is in
//! `render`, and what an accepted item does is the app's business.
//!
//! The palette has two modes, chosen by the first character of the query and
//! changed by typing it: `?` lists the binds (help), `:` or `>` lists every
//! action and runs a typed one. No prefix is help. A `!` after the `:` makes
//! the rest of the line a shell command, as in vim.

use crate::lineedit::{self, Cmd, Edit, LineEdit};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::keys::Chord;
use crate::layout::PaneId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Pane(PaneId),
    Session(usize),
    /// Create a session named by the query.
    NewSession,
    /// A ranma server, by name (the server switcher).
    Server(String),
    /// Run this bind: from the global table if the flag is set. More than
    /// one chord is a key inside folders (`g s`).
    Bind(Vec<Chord>, bool),
    /// An action from the catalogue. One that needs an argument is completed
    /// into the query instead of run.
    Action {
        name: String,
        needs_arg: bool,
    },
    /// A typed command line that parses as an action.
    Run(String),
    /// A typed command line that does not parse; the label says why.
    Invalid,
    /// A shell command line (`:!make`); empty, a shell.
    Shell(String),
    /// A toolbar's button, by the toolbar's name and its index (`⋯`).
    Button(String, usize),
    /// Go to this workspace (0 is the scratchpad).
    Workspace(u8),
    /// Open an empty workspace, named by the query if there is one.
    NewWorkspace,
    /// The item at this index of a picker a plugin opened (`ranma.picker`).
    Lua(usize),
    /// A theme, by name (`choose_theme`).
    Theme(String),
    /// A pane closed by hand, by its place in the index (`closed_panes`).
    Closed(usize),
}

/// One value a built-in action's argument can take, offered in the palette
/// as the argument is typed: `mobile` for `profile`, `3` for `workspace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgValue {
    /// The argument as typed (a word, or more: `touch on` for `toolbar`).
    pub text: String,
    /// Said beside it: a workspace's name, a session's panes.
    pub detail: String,
    /// The one in use now (the profile, the session, the workspace).
    pub current: bool,
}

impl ArgValue {
    pub fn new(text: impl Into<String>) -> ArgValue {
        ArgValue {
            text: text.into(),
            detail: String::new(),
            current: false,
        }
    }
}

/// What the palette shows, by what the query starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    /// `?`, or nothing.
    Help,
    /// `:` or `>`.
    Command,
    /// `:!` or `>!`: a line for the shell.
    Shell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    /// Shown dimmed to the right; not matched against.
    pub detail: String,
    pub target: Target,
    /// Where you are now (the shown session, the focused pane): marked in the list.
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Panes,
    Sessions,
    /// The sessions again, choosing where the current workspace goes.
    MoveWorkspace,
    /// Help and the command palette: one list, two modes (see [`PaletteMode`]).
    Palette,
    /// A one-line prompt renaming the session at this index.
    RenameSession(usize),
    RenameWorkspace(u8),
    RenamePane(PaneId),
    /// "Quit ranma?": y or Enter confirms, anything else cancels.
    ConfirmQuit,
    /// "Update ranma?", answered the same way.
    ConfirmUpdate,
    /// The ranma servers: Enter moves this terminal to one, Ctrl+X kills one.
    Servers,
    /// "Bring back the last session?": Enter, y or r restores and runs each
    /// pane's command, w restores with them waiting, anything else declines.
    ConfirmRestore,
    /// "Kill server NAME?", answered as ConfirmQuit.
    ConfirmKill(String),
    /// "Close workspace N, ending ...?", answered as ConfirmQuit: the
    /// workspace and the panes it held when asked.
    ConfirmCloseWorkspace(u8, Vec<PaneId>),
    /// "Open NAME?", for a file `ranma.open_here` fetched that is not of a
    /// kind opened unasked: only `y` opens, and keys in its first
    /// [`CONFIRM_OPEN_ARMS_AFTER`] are dropped, since it comes up on its own.
    ConfirmOpen(std::path::PathBuf),
    /// "This pane shows this server inside itself": `l` closes the pane, `r`
    /// or Esc disconnects the terminal at the far side; it comes up on its
    /// own too, so it drops its first keys as [`Kind::ConfirmOpen`] does, and
    /// any other key leaves it standing.
    ConfirmLoop(PaneId),
    /// A pane's right-click menu: entries that run an action on it.
    Menu,
    /// The buttons of a toolbar that did not fit on it (its `⋯`).
    ToolbarMore,
    /// The workspaces of the shown session (`workspace_switcher`).
    Workspaces,
    /// The layouts, declared and saved (`load_layout`).
    Layouts,
    /// A one-line prompt naming the layout `save_layout` writes.
    SaveLayout,
    /// The layouts a workspace can be laid out in (`workspace_layout`).
    WorkspaceLayout,
    /// The paste buffers (`choose_buffer`).
    Buffers,
    /// A list a plugin opened (`ranma.picker`).
    Lua,
    /// The themes (`choose_theme`): each shown as the selection reaches it.
    Themes,
    /// A one-line prompt a plugin opened (`ranma.input`).
    LuaInput,
    /// `export_settings` without a way: `f` files, `m` merge.
    ExportHow,
    /// Before a merge edits the person's files.
    ConfirmExportMerge,
    /// After an export: clear what it took from settings.toml?
    ConfirmExportClear,
    /// The panes closed by hand (`closed_panes`): Enter reopens one, Ctrl+O
    /// shows its text.
    ClosedPanes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Still open.
    Open,
    Cancel,
    Accept(Target),
    /// Enter on a prompt, with its text.
    Submit(String),
    /// Ctrl+R on a session: rename it.
    Rename(usize),
    /// Ctrl+X on a server: kill it (after asking).
    Kill(String),
    /// Ctrl+X on a workspace: close it (asking when something runs there).
    CloseWorkspace(u8),
    /// Ctrl+O on a closed pane: show what it showed.
    Show(usize),
}

#[derive(Debug, Clone)]
pub struct Picker {
    pub kind: Kind,
    pub title: String,
    /// Shown in place of the query line when there is nothing to type (a
    /// yes/no question).
    pub message: Option<String>,
    /// What is typed, with its caret (`lineedit`).
    pub query: LineEdit,
    items: Vec<Item>,
    /// Index into `visible()`, not into `items`.
    pub selected: usize,
    /// A key moved the selection or typed: until then a sheet highlights
    /// nothing, since a tap, not Enter, is what picks there.
    pub touched: bool,
    /// Rows of faces a sheet is scrolled down by (the wheel, a swipe).
    pub scroll: usize,
    /// The palette's user commands (`ranma.command`), each with the values
    /// its `complete` offers: a typed line naming one is run, not parsed as
    /// an action.
    pub user_commands: Vec<(String, Vec<String>)>,
    /// The values each built-in action's argument can take, by its name,
    /// gathered as the palette opens: typing filters them and calls nothing.
    pub arg_values: Vec<(String, Vec<ArgValue>)>,
    /// Rows the list shows, for Page Up/Down; the app sets it from the
    /// layout before a key (0: not known, a page is then 10).
    pub page: usize,
    /// When it opened: a question that comes up on its own drops the keys
    /// of its first moments, typed before anyone could have read it.
    pub opened: std::time::Instant,
}

/// How long `Kind::ConfirmOpen` drops keys after it opens. It comes up when
/// a fetch ends, not at a key, so a key in flight (Enter, a `y` in a word)
/// must not answer it.
pub const CONFIRM_OPEN_ARMS_AFTER: std::time::Duration = std::time::Duration::from_millis(600);

impl Picker {
    pub fn new(kind: Kind, title: impl Into<String>, items: Vec<Item>) -> Picker {
        Picker {
            kind,
            title: title.into(),
            message: None,
            query: LineEdit::new(),
            items,
            selected: 0,
            touched: false,
            scroll: 0,
            user_commands: Vec::new(),
            arg_values: Vec::new(),
            page: 0,
            opened: std::time::Instant::now(),
        }
    }

    pub fn prompt(kind: Kind, title: impl Into<String>, initial: &str) -> Picker {
        let mut p = Picker::new(kind, title, Vec::new());
        p.query.set(initial);
        p
    }

    /// A question answered with one key: `message` is shown, nothing is typed.
    pub fn question(kind: Kind, title: impl Into<String>, message: impl Into<String>) -> Picker {
        let mut p = Picker::new(kind, title, Vec::new());
        p.message = Some(message.into());
        p
    }

    /// The palette, opened in a mode: its prefix is already typed.
    pub fn palette(items: Vec<Item>, mode: PaletteMode) -> Picker {
        let mut p = Picker::new(Kind::Palette, "", items);
        p.query.set(match mode {
            PaletteMode::Help => "?",
            PaletteMode::Command => ":",
            PaletteMode::Shell => ":!",
        });
        p
    }

    /// The palette's mode and the query without its prefix.
    pub fn palette_mode(&self) -> Option<(PaletteMode, &str)> {
        if self.kind != Kind::Palette {
            return None;
        }
        let q = self.query.as_str();
        Some(match q.chars().next() {
            Some(':' | '>') if q[1..].starts_with('!') => (PaletteMode::Shell, &q[2..]),
            Some(':' | '>') => (PaletteMode::Command, &q[1..]),
            Some('?') => (PaletteMode::Help, &q[1..]),
            _ => (PaletteMode::Help, q),
        })
    }

    /// The title over the box. The palette's says which mode it is in and how to
    /// get to the other one, since the mode is one keystroke away.
    pub fn heading(&self) -> &str {
        match self.palette_mode() {
            Some((PaletteMode::Help, _)) => {
                "keys  (type to filter · enter runs it · : for commands)"
            }
            Some((PaletteMode::Command, _)) => {
                "commands  (tab completes · enter runs · ? for keys)"
            }
            Some((PaletteMode::Shell, _)) => "shell  (enter runs · backspace for commands)",
            None => &self.title,
        }
    }

    /// Start on the item marked current, so Enter stays put and the arrows move
    /// from where you are.
    /// Every item, as the picker was opened with them.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn select_current(&mut self) -> &mut Self {
        self.selected = self.visible().iter().position(|it| it.current).unwrap_or(0);
        self
    }

    pub fn is_prompt(&self) -> bool {
        matches!(
            self.kind,
            Kind::RenameSession(_)
                | Kind::RenameWorkspace(_)
                | Kind::SaveLayout
                | Kind::LuaInput
                | Kind::RenamePane(_)
                | Kind::ConfirmQuit
                | Kind::ConfirmRestore
                | Kind::ConfirmUpdate
                | Kind::ConfirmKill(_)
                | Kind::ConfirmCloseWorkspace(..)
                | Kind::ConfirmOpen(_)
                | Kind::ConfirmLoop(_)
                | Kind::ExportHow
                | Kind::ConfirmExportMerge
                | Kind::ConfirmExportClear
        )
    }

    /// The items matching the query, best first, plus "new session" when the
    /// session switcher's query names no existing session.
    pub fn visible(&self) -> Vec<Item> {
        if self.is_prompt() {
            return Vec::new();
        }
        let mode = self.palette_mode();
        // A shell line filters nothing: what is typed is all there is to run.
        if let Some((PaletteMode::Shell, line)) = mode {
            let line = line.trim();
            return vec![Item {
                label: if line.is_empty() {
                    "open a shell".into()
                } else {
                    format!("run: {line}")
                },
                detail: String::new(),
                target: Target::Shell(line.to_string()),
                current: false,
            }];
        }
        // In command mode only the action's name filters: what follows it is
        // the argument being typed, not part of the search.
        let query = match mode {
            Some((PaletteMode::Command, rest)) => rest.split_whitespace().next().unwrap_or(""),
            Some((_, rest)) => rest,
            None => &self.query,
        };
        let shown = |t: &Target| match mode {
            Some((PaletteMode::Help, _)) => matches!(t, Target::Bind(..)),
            Some(_) => matches!(t, Target::Action { .. }),
            None => true,
        };
        let mut scored: Vec<(i64, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| shown(&it.target))
            .filter_map(|(i, it)| {
                // The label counts most; the detail ("workspace 2", "global") still
                // lets a query narrow by it.
                fuzzy_score(query, &it.label)
                    .map(|s| s + 1000)
                    .or_else(|| fuzzy_score(query, &format!("{} {}", it.label, it.detail)))
                    .map(|s| (s, i))
            })
            .collect();
        // Stable on ties: the order the app listed them in (recency, position).
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut out: Vec<Item> = scored
            .into_iter()
            .map(|(_, i)| self.items[i].clone())
            .collect();
        let q = self.query.trim();
        if self.kind == Kind::Workspaces {
            // A name no workspace has offers one; with nothing typed, an
            // empty one.
            if q.is_empty() {
                out.push(Item {
                    label: "+ new workspace".into(),
                    detail: String::new(),
                    target: Target::NewWorkspace,
                    current: false,
                });
            } else if !self
                .items
                .iter()
                .any(|it| it.label.split_once(':').is_some_and(|(_, n)| n == q))
            {
                out.push(Item {
                    label: format!("new workspace: {q}"),
                    detail: String::new(),
                    target: Target::NewWorkspace,
                    current: false,
                });
            }
        }
        if matches!(self.kind, Kind::Sessions | Kind::MoveWorkspace)
            && !q.is_empty()
            && !self.items.iter().any(|it| it.label == q)
        {
            out.push(Item {
                label: format!("new session: {q}"),
                detail: String::new(),
                target: Target::NewSession,
                current: false,
            });
        }
        // An argument typed: the line itself is first, parsed as a bind would be,
        // so a mistake says what is wrong before anything runs.
        if let Some((PaletteMode::Command, rest)) = mode {
            let line = rest.trim();
            let mut words = rest.trim_start().splitn(2, char::is_whitespace);
            let first = words.next().unwrap_or("");
            if let Some((_, values)) = self.user_commands.iter().find(|(n, _)| n == first)
                && let Some(arg) = words.next()
            {
                // A user command's argument: what it completes to, then the
                // line as typed, which is what Enter runs.
                let arg = arg.trim_start();
                let mut front: Vec<Item> = Vec::new();
                if !arg.trim().is_empty() {
                    front.push(Item {
                        label: format!("run: {line}"),
                        detail: String::new(),
                        target: Target::Run(line.to_string()),
                        current: false,
                    });
                }
                front.extend(
                    values
                        .iter()
                        .filter(|v| v.starts_with(arg) && v.as_str() != arg.trim())
                        .map(|v| Item {
                            label: format!("{first} {v}"),
                            detail: String::new(),
                            target: Target::Run(format!("{first} {v}")),
                            current: false,
                        }),
                );
                front.extend(out);
                return front;
            }
            let typed = if line.contains(char::is_whitespace) {
                Some(match line.parse::<crate::action::Action>() {
                    Ok(_) => Item {
                        label: format!("run: {line}"),
                        detail: String::new(),
                        target: Target::Run(line.to_string()),
                        current: false,
                    },
                    Err(e) => Item {
                        label: format!("✗ {e}"),
                        detail: String::new(),
                        target: Target::Invalid,
                        current: false,
                    },
                })
            } else {
                None
            };
            // A built-in action's argument: the values that start with what
            // is typed. They head the list, above the line as typed, unless
            // the argument is one of them already: then Enter runs that, and
            // not a longer value starting the same (`mobile_nested`).
            if let Some((_, values)) = self.arg_values.iter().find(|(n, _)| n == first)
                && let Some(arg) = words.next()
            {
                let arg = arg.trim_start();
                let exact = values.iter().any(|v| v.text == arg.trim());
                let offered: Vec<Item> = values
                    .iter()
                    .filter(|v| v.text.starts_with(arg) && v.text != arg.trim())
                    .map(|v| Item {
                        label: format!("{first} {}", v.text),
                        detail: v.detail.clone(),
                        target: Target::Run(format!("{first} {}", v.text)),
                        current: v.current,
                    })
                    .collect();
                if !offered.is_empty() {
                    let mut front = Vec::new();
                    if exact {
                        front.extend(typed);
                        front.extend(offered);
                    } else {
                        front.extend(offered);
                        front.extend(typed);
                    }
                    front.extend(out);
                    return front;
                }
            }
            if let Some(item) = typed {
                out.insert(0, item);
            }
        }
        out
    }

    /// Put an action's name in the query, ready for its argument.
    fn complete(&mut self, name: &str) {
        let prefix = self.query.chars().next().filter(|c| matches!(c, ':' | '>'));
        self.query.set(format!("{}{name} ", prefix.unwrap_or(':')));
        self.selected = 0;
    }

    /// How many bytes of the query come before what the box shows of it
    /// (`shown`): the palette's mode prefix, else none.
    pub fn query_shift(&self, shown: &str) -> usize {
        if self.query.ends_with(shown) {
            self.query.len() - shown.len()
        } else {
            0
        }
    }

    /// Where editing stops on the left: after the palette's mode prefix, so
    /// Home, ctrl+u and the word keys keep the mode. Backspace right after it
    /// still takes it, which is how the mode is changed.
    fn floor(&self) -> usize {
        match self.palette_mode() {
            Some((PaletteMode::Shell, _)) => 2,
            Some(_) if self.query.starts_with([':', '>', '?']) => 1,
            _ => 0,
        }
    }

    /// A key for the query line, after the picker's own keys had their turn.
    fn edit(&mut self, key: &KeyEvent) {
        let Some(cmd) = lineedit::command(key) else {
            return;
        };
        let floor = self.floor();
        let edit = if cmd == Cmd::Backspace && self.query.caret() == floor {
            self.query.apply(cmd, 0)
        } else {
            self.query.apply(cmd, floor)
        };
        if edit == Edit::Changed {
            self.selected = 0;
        }
    }

    pub fn key(&mut self, key: &KeyEvent) -> Outcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.kind == Kind::ExportHow {
            return match key.code {
                KeyCode::Char('f' | 'F') if !ctrl => Outcome::Submit("files".into()),
                KeyCode::Char('m' | 'M') if !ctrl => Outcome::Submit("merge".into()),
                _ => Outcome::Cancel,
            };
        }
        if let Kind::ConfirmOpen(_) = self.kind {
            if self.opened.elapsed() < CONFIRM_OPEN_ARMS_AFTER {
                return Outcome::Open;
            }
            // Not Enter: a file that may run is opened only by a key typed
            // for this question.
            return match key.code {
                KeyCode::Char('y' | 'Y') if !ctrl => Outcome::Submit("y".into()),
                _ => Outcome::Cancel,
            };
        }
        if let Kind::ConfirmLoop(_) = self.kind {
            if self.opened.elapsed() < CONFIRM_OPEN_ARMS_AFTER {
                return Outcome::Open;
            }
            return match key.code {
                KeyCode::Char('l' | 'L') if !ctrl => Outcome::Submit("local".into()),
                KeyCode::Char('r' | 'R') if !ctrl => Outcome::Submit("remote".into()),
                KeyCode::Esc => Outcome::Cancel,
                _ => Outcome::Open,
            };
        }
        // A yes/no question: one key answers it, and only yes is yes.
        if matches!(
            self.kind,
            Kind::ConfirmQuit
                | Kind::ConfirmUpdate
                | Kind::ConfirmKill(_)
                | Kind::ConfirmCloseWorkspace(..)
                | Kind::ConfirmRestore
                | Kind::ConfirmExportMerge
                | Kind::ConfirmExportClear
        ) {
            return match key.code {
                // The restore offer runs what it brings back on Enter (the
                // owner's call, 2026-12-03); `w` leaves each command waiting.
                KeyCode::Char('w') if !ctrl && self.kind == Kind::ConfirmRestore => {
                    Outcome::Submit("wait".into())
                }
                KeyCode::Char('r') if !ctrl && self.kind == Kind::ConfirmRestore => {
                    Outcome::Submit("y".into())
                }
                KeyCode::Enter | KeyCode::Char('y' | 'Y') if !ctrl => Outcome::Submit("y".into()),
                _ => Outcome::Cancel,
            };
        }
        let n = self.visible().len();
        match key.code {
            KeyCode::Esc => return Outcome::Cancel,
            KeyCode::Char('c' | 'g') if ctrl => return Outcome::Cancel,
            KeyCode::Enter => {
                if self.is_prompt() {
                    return Outcome::Submit(self.query.trim().to_string());
                }
                return match self
                    .visible()
                    .get(self.selected)
                    .map(|it| it.target.clone())
                {
                    Some(Target::Action {
                        name,
                        needs_arg: true,
                    }) => {
                        self.complete(&name);
                        Outcome::Open
                    }
                    Some(Target::Invalid) | None => Outcome::Open,
                    Some(t) => Outcome::Accept(t),
                };
            }
            KeyCode::Tab if matches!(self.palette_mode(), Some((PaletteMode::Command, _))) => {
                match self
                    .visible()
                    .get(self.selected)
                    .map(|it| it.target.clone())
                {
                    Some(Target::Action { name, .. }) => self.complete(&name),
                    // An argument offered: into the line, to run or go on from.
                    Some(Target::Run(line)) => {
                        let prefix = self.query.chars().next().unwrap_or(':');
                        self.query.set(format!("{prefix}{line}"));
                        self.selected = 0;
                    }
                    _ => {}
                }
            }
            KeyCode::Char('r') if ctrl && self.kind == Kind::Sessions => {
                if let Some(Item {
                    target: Target::Session(i),
                    ..
                }) = self.visible().get(self.selected)
                {
                    return Outcome::Rename(*i);
                }
            }
            KeyCode::Char('x') if ctrl && self.kind == Kind::Servers => {
                if let Some(Item {
                    target: Target::Server(name),
                    ..
                }) = self.visible().get(self.selected)
                {
                    return Outcome::Kill(name.clone());
                }
            }
            KeyCode::Char('x') if ctrl && self.kind == Kind::Workspaces => {
                if let Some(Item {
                    target: Target::Workspace(n),
                    ..
                }) = self.visible().get(self.selected)
                {
                    return Outcome::CloseWorkspace(*n);
                }
            }
            KeyCode::Char('o') if ctrl && self.kind == Kind::ClosedPanes => {
                if let Some(Item {
                    target: Target::Closed(i),
                    ..
                }) = self.visible().get(self.selected)
                {
                    return Outcome::Show(*i);
                }
            }
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Char('p') if ctrl => self.selected = self.selected.saturating_sub(1),
            KeyCode::Char('k') if ctrl && !self.is_prompt() => {
                self.selected = self.selected.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Tab => {
                self.selected = (self.selected + 1).min(n.saturating_sub(1))
            }
            KeyCode::Char('n' | 'j') if ctrl => {
                self.selected = (self.selected + 1).min(n.saturating_sub(1))
            }
            // A page keeps one row of the last in view, as less and vim do.
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(self.step()),
            KeyCode::PageDown => {
                self.selected = (self.selected + self.step()).min(n.saturating_sub(1))
            }
            // A list's Home and End, and ctrl+k (up), are the list's, as
            // before the query had a caret; a prompt has no list, so there
            // they edit the line (DESIGN.md, "Text fields have a caret").
            KeyCode::Home if !self.is_prompt() => self.selected = 0,
            KeyCode::End if !self.is_prompt() => self.selected = n.saturating_sub(1),
            _ => self.edit(key),
        }
        Outcome::Open
    }

    fn step(&self) -> usize {
        match self.page {
            0 => 10,
            h => h.saturating_sub(1).max(1),
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.query.insert_str(text.lines().next().unwrap_or(""));
        self.selected = 0;
    }
}

/// Subsequence fuzzy match, case-insensitive. `None` if `query` is not a
/// subsequence of `label`. Higher is better: consecutive characters, matches at
/// the start of a word, and a match at the very start all score; long labels and
/// gaps cost a little.
pub fn fuzzy_score(query: &str, label: &str) -> Option<i64> {
    let q: Vec<char> = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if q.is_empty() {
        return Some(0);
    }
    let l: Vec<char> = label.to_lowercase().chars().collect();
    let mut score = 0i64;
    let mut qi = 0;
    let mut prev: Option<usize> = None;
    for (i, c) in l.iter().enumerate() {
        if qi < q.len() && *c == q[qi] {
            score += 1;
            if prev == Some(i.wrapping_sub(1)) {
                score += 5;
            }
            if i == 0 {
                score += 8;
            } else if !l[i - 1].is_alphanumeric() {
                score += 4;
            }
            if let Some(p) = prev {
                score -= (i - p - 1).min(3) as i64;
            }
            prev = Some(i);
            qi += 1;
        }
    }
    (qi == q.len()).then(|| score * 10 - l.len() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(labels: &[&str]) -> Vec<Item> {
        labels
            .iter()
            .enumerate()
            .map(|(i, l)| Item {
                label: l.to_string(),
                detail: String::new(),
                target: Target::Session(i),
                current: false,
            })
            .collect()
    }

    fn typed(p: &mut Picker, s: &str) {
        for c in s.chars() {
            p.key(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
    }

    #[test]
    fn fuzzy_prefers_prefixes_and_runs() {
        assert!(fuzzy_score("kum", "kumiko").unwrap() > fuzzy_score("kum", "work-kum-x").unwrap());
        assert!(fuzzy_score("nv", "nvim src").unwrap() > fuzzy_score("nv", "a n b v").unwrap());
        assert_eq!(fuzzy_score("xyz", "kumiko"), None);
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert!(fuzzy_score("KUM", "kumiko").is_some());
    }

    #[test]
    fn typing_filters_and_resets_selection() {
        let mut p = Picker::new(Kind::Panes, "panes", items(&["htop", "nvim", "zsh"]));
        p.key(&KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(p.selected, 1);
        typed(&mut p, "nv");
        assert_eq!(p.selected, 0);
        let v = p.visible();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].label, "nvim");
        assert_eq!(
            p.key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Outcome::Accept(Target::Session(1))
        );
    }

    #[test]
    fn session_picker_offers_to_create() {
        let mut p = Picker::new(Kind::Sessions, "sessions", items(&["main"]));
        typed(&mut p, "work");
        let v = p.visible();
        assert_eq!(v.last().unwrap().target, Target::NewSession);
        // An exact name does not offer a duplicate.
        let mut p = Picker::new(Kind::Sessions, "sessions", items(&["main"]));
        typed(&mut p, "main");
        assert!(p.visible().iter().all(|i| i.target != Target::NewSession));
    }

    #[test]
    fn opens_on_the_current_item() {
        let mut list = items(&["main", "ai-projects", "kumiko"]);
        list[1].current = true;
        let mut p = Picker::new(Kind::Sessions, "sessions", list);
        p.select_current();
        assert_eq!(p.selected, 1);
        assert_eq!(
            p.key(&KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
            Outcome::Open
        );
        assert_eq!(p.selected, 2);
        // With nothing marked it starts at the top.
        let mut p = Picker::new(Kind::Sessions, "sessions", items(&["a", "b"]));
        p.select_current();
        assert_eq!(p.selected, 0);
    }

    #[test]
    fn moving_a_workspace_offers_a_new_session_too() {
        let mut p = Picker::new(Kind::MoveWorkspace, "move", items(&["main"]));
        typed(&mut p, "ai");
        assert_eq!(p.visible().last().unwrap().target, Target::NewSession);
    }

    #[test]
    fn prompt_submits_text_and_esc_cancels() {
        let mut p = Picker::prompt(Kind::RenameSession(0), "rename", "main");
        p.key(&KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        typed(&mut p, "x");
        assert_eq!(
            p.key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Outcome::Submit("maix".into())
        );
        assert_eq!(
            p.key(&KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Outcome::Cancel
        );
    }

    #[test]
    fn ctrl_r_renames_the_selected_session() {
        let mut p = Picker::new(Kind::Sessions, "sessions", items(&["a", "b"]));
        p.key(&KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
        assert_eq!(
            p.key(&KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)),
            Outcome::Rename(1)
        );
    }

    #[test]
    fn quit_confirmation_takes_only_yes() {
        for (code, out) in [
            (KeyCode::Char('y'), Outcome::Submit("y".into())),
            (KeyCode::Enter, Outcome::Submit("y".into())),
            (KeyCode::Char('n'), Outcome::Cancel),
            (KeyCode::Char('q'), Outcome::Cancel),
            (KeyCode::Esc, Outcome::Cancel),
        ] {
            let mut p = Picker::prompt(Kind::ConfirmQuit, "quit?", "");
            assert_eq!(
                p.key(&KeyEvent::new(code, KeyModifiers::NONE)),
                out,
                "{code:?}"
            );
        }
    }

    #[test]
    fn page_keys_home_and_end_move_the_selection() {
        let mut p = Picker::new(Kind::Panes, "", items(&["a"; 30]));
        key(&mut p, KeyCode::End);
        assert_eq!(p.selected, 29);
        key(&mut p, KeyCode::Home);
        assert_eq!(p.selected, 0);
        // Unknown height: a page is 10.
        key(&mut p, KeyCode::PageDown);
        assert_eq!(p.selected, 10);
        // A list of 8 rows: a page keeps one in view.
        p.page = 8;
        key(&mut p, KeyCode::PageDown);
        assert_eq!(p.selected, 17);
        key(&mut p, KeyCode::PageUp);
        key(&mut p, KeyCode::PageUp);
        key(&mut p, KeyCode::PageUp);
        assert_eq!(p.selected, 0, "clamped at the top");
        for _ in 0..10 {
            key(&mut p, KeyCode::PageDown);
        }
        assert_eq!(p.selected, 29, "and at the bottom");
    }

    #[test]
    fn selection_stays_in_range() {
        let mut p = Picker::new(Kind::Panes, "panes", items(&["a"]));
        for _ in 0..5 {
            p.key(&KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        assert_eq!(p.selected, 0);
        let mut empty = Picker::new(Kind::Panes, "panes", Vec::new());
        assert_eq!(
            empty.key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Outcome::Open
        );
    }

    fn key(p: &mut Picker, code: KeyCode) -> Outcome {
        p.key(&KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// Opening a far file not in `open_here_kinds`: the keys of its first
    /// moments are dropped, then only `y` opens. Enter, which a shell eats
    /// all day, cancels.
    #[test]
    fn a_far_file_opens_only_on_a_y_typed_for_the_question() {
        let ask = || {
            Picker::question(
                Kind::ConfirmOpen("/tmp/x.html".into()),
                "open here",
                "Open x.html?",
            )
        };
        let mut p = ask();
        assert!(p.is_prompt());
        assert_eq!(key(&mut p, KeyCode::Char('y')), Outcome::Open, "too soon");
        assert_eq!(key(&mut p, KeyCode::Enter), Outcome::Open, "too soon");
        p.opened -= CONFIRM_OPEN_ARMS_AFTER;
        assert_eq!(key(&mut p, KeyCode::Char('y')), Outcome::Submit("y".into()));
        assert_eq!(key(&mut p, KeyCode::Char('Y')), Outcome::Submit("y".into()));
        assert_eq!(key(&mut p, KeyCode::Enter), Outcome::Cancel);
        assert_eq!(key(&mut p, KeyCode::Char('n')), Outcome::Cancel);
        assert_eq!(
            p.key(&KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)),
            Outcome::Cancel
        );
    }

    #[test]
    fn a_loop_is_answered_by_its_own_keys_once_they_can_be_meant_for_it() {
        let mut p = Picker::question(Kind::ConfirmLoop(7), "loop", "?");
        assert!(p.is_prompt());
        for k in [KeyCode::Char('l'), KeyCode::Char('r'), KeyCode::Esc] {
            assert_eq!(key(&mut p, k), Outcome::Open, "too soon");
        }
        p.opened -= CONFIRM_OPEN_ARMS_AFTER;
        assert_eq!(key(&mut p, KeyCode::Enter), Outcome::Open);
        assert_eq!(key(&mut p, KeyCode::Char('y')), Outcome::Open);
        assert_eq!(
            key(&mut p, KeyCode::Char('l')),
            Outcome::Submit("local".into())
        );
        assert_eq!(
            key(&mut p, KeyCode::Char('r')),
            Outcome::Submit("remote".into())
        );
        assert_eq!(key(&mut p, KeyCode::Esc), Outcome::Cancel);
    }

    fn palette(mode: PaletteMode) -> Picker {
        let mut items = vec![Item {
            label: "ctrl+b t               new_pane".into(),
            detail: String::new(),
            target: Target::Bind(vec!["t".parse().unwrap()], false),
            current: false,
        }];
        for (name, needs_arg) in [("new_pane", false), ("workspace", true), ("detach", false)] {
            items.push(Item {
                label: name.into(),
                detail: String::new(),
                target: Target::Action {
                    name: name.into(),
                    needs_arg,
                },
                current: false,
            });
        }
        Picker::palette(items, mode)
    }

    #[test]
    fn the_prefix_is_the_mode() {
        let mut p = palette(PaletteMode::Help);
        assert_eq!(p.query, "?");
        assert!(
            p.visible()
                .iter()
                .all(|i| matches!(i.target, Target::Bind(..)))
        );
        assert!(p.heading().starts_with("keys"));
        // Over the prefix and back: nothing typed is help, ":" and ">" commands.
        key(&mut p, KeyCode::Backspace);
        assert_eq!(p.palette_mode(), Some((PaletteMode::Help, "")));
        for prefix in [':', '>'] {
            p.query.clear();
            key(&mut p, KeyCode::Char(prefix));
            assert_eq!(p.palette_mode(), Some((PaletteMode::Command, "")));
            assert_eq!(p.visible().len(), 3);
            assert!(p.heading().starts_with("commands"));
        }
        // Ctrl+U clears what was typed, not the mode.
        typed(&mut p, "det");
        p.key(&KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(p.query, ">");
    }

    fn with(p: &mut Picker, code: KeyCode, m: KeyModifiers) -> Outcome {
        p.key(&KeyEvent::new(code, m))
    }

    #[test]
    fn a_prompt_edits_at_its_caret_with_home_and_end_too() {
        let mut p = Picker::prompt(Kind::LuaInput, "API", "https://kumiko.ink/hours");
        for _ in 0..5 {
            key(&mut p, KeyCode::Left);
        }
        typed(&mut p, "api/");
        assert_eq!(p.query, "https://kumiko.ink/api/hours");
        // No list in a prompt: Home and End are the line's ends, ctrl+k
        // takes the rest of it.
        key(&mut p, KeyCode::Home);
        assert_eq!(p.query.caret(), 0);
        key(&mut p, KeyCode::Delete);
        key(&mut p, KeyCode::End);
        assert_eq!(p.query.caret(), 27);
        with(&mut p, KeyCode::Char('b'), KeyModifiers::ALT);
        with(&mut p, KeyCode::Char('k'), KeyModifiers::CONTROL);
        assert_eq!(p.query, "ttps://kumiko.ink/api/");
        with(&mut p, KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(p.query, "");
        // A paste goes in at the caret, its first line only.
        p.query.set("ab");
        key(&mut p, KeyCode::Left);
        p.paste("XY\nZ");
        assert_eq!(p.query, "aXYb");
        assert_eq!(key(&mut p, KeyCode::Enter), Outcome::Submit("aXYb".into()));
    }

    #[test]
    fn a_list_keeps_its_keys_and_the_query_gets_the_rest() {
        let mut p = Picker::new(Kind::Sessions, "s", items(&["one", "two", "three"]));
        // Home, End and ctrl+k still move the list.
        key(&mut p, KeyCode::End);
        assert_eq!(p.selected, 2);
        with(&mut p, KeyCode::Char('k'), KeyModifiers::CONTROL);
        assert_eq!(p.selected, 1);
        key(&mut p, KeyCode::Home);
        assert_eq!(p.selected, 0);
        // ←→ and ctrl+a/e move the caret; a change selects the best again,
        // a move does not.
        typed(&mut p, "tre");
        key(&mut p, KeyCode::Left);
        key(&mut p, KeyCode::Left);
        typed(&mut p, "h");
        assert_eq!((p.query.as_str(), p.query.caret()), ("thre", 2));
        key(&mut p, KeyCode::Backspace);
        assert_eq!((p.query.as_str(), p.query.caret()), ("tre", 1));
        typed(&mut p, "h");
        key(&mut p, KeyCode::Down);
        assert_eq!(p.selected, 1, "three, and a new session named thre");
        with(&mut p, KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert_eq!((p.query.caret(), p.selected), (4, 1));
        with(&mut p, KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!((p.query.as_str(), p.selected), ("", 0));
    }

    #[test]
    fn the_palette_caret_stays_after_its_prefix() {
        let mut p = palette(PaletteMode::Command);
        typed(&mut p, "detach now");
        with(&mut p, KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(p.query.caret(), 1, "after the `:`, not before it");
        key(&mut p, KeyCode::Left);
        assert_eq!(p.query.caret(), 1);
        typed(&mut p, "x");
        assert_eq!(p.query, ":xdetach now");
        // Word back and ctrl+u stop at the prefix.
        with(&mut p, KeyCode::Char('e'), KeyModifiers::CONTROL);
        with(&mut p, KeyCode::Char('w'), KeyModifiers::CONTROL);
        with(&mut p, KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(p.query, ":");
        typed(&mut p, "ab");
        key(&mut p, KeyCode::Left);
        with(&mut p, KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!((p.query.as_str(), p.query.caret()), (":b", 1));
        // Backspace right after it still takes it: that changes the mode.
        key(&mut p, KeyCode::Backspace);
        assert_eq!(p.palette_mode(), Some((PaletteMode::Help, "b")));
        assert_eq!(p.query_shift("b"), 0);
        p.query.set("?x");
        assert_eq!(p.query_shift("x"), 1);
    }

    #[test]
    fn commands_run_bare_or_complete_for_an_argument() {
        let mut p = palette(PaletteMode::Command);
        typed(&mut p, "det");
        assert_eq!(
            key(&mut p, KeyCode::Enter),
            Outcome::Accept(Target::Action {
                name: "detach".into(),
                needs_arg: false
            })
        );
        // One that needs an argument is completed instead of run...
        let mut p = palette(PaletteMode::Command);
        typed(&mut p, "works");
        assert_eq!(key(&mut p, KeyCode::Enter), Outcome::Open);
        assert_eq!(p.query, ":workspace ");
        // ...and Tab completes any of them.
        let mut p = palette(PaletteMode::Command);
        typed(&mut p, "new");
        key(&mut p, KeyCode::Tab);
        assert_eq!(p.query, ":new_pane ");
    }

    #[test]
    fn a_bang_after_the_colon_is_a_shell_line() {
        for prefix in [':', '>'] {
            let mut p = palette(PaletteMode::Command);
            p.query.set(prefix.to_string());
            key(&mut p, KeyCode::Char('!'));
            assert_eq!(p.palette_mode(), Some((PaletteMode::Shell, "")));
            assert!(p.heading().starts_with("shell"));
            // Nothing typed is a shell.
            assert_eq!(
                key(&mut p, KeyCode::Enter),
                Outcome::Accept(Target::Shell(String::new()))
            );
            // The line is the shell's: no action filters by it or refuses it,
            // and Tab, with nothing to complete, leaves it alone.
            typed(&mut p, " workspace 0 | wc -l ");
            key(&mut p, KeyCode::Tab);
            let v = p.visible();
            assert_eq!(v.len(), 1);
            assert_eq!(v[0].label, "run: workspace 0 | wc -l");
            assert_eq!(
                key(&mut p, KeyCode::Enter),
                Outcome::Accept(Target::Shell("workspace 0 | wc -l".into()))
            );
            // Ctrl+U keeps the mode; Backspace then goes back to commands.
            with(&mut p, KeyCode::Char('u'), KeyModifiers::CONTROL);
            assert_eq!(p.palette_mode(), Some((PaletteMode::Shell, "")));
            key(&mut p, KeyCode::Backspace);
            assert_eq!(p.palette_mode(), Some((PaletteMode::Command, "")));
        }
        assert_eq!(
            palette(PaletteMode::Shell).palette_mode(),
            Some((PaletteMode::Shell, ""))
        );
        // Only right after the prefix: elsewhere it is a character.
        let mut p = palette(PaletteMode::Command);
        typed(&mut p, "exec echo hi!");
        assert_eq!(p.visible()[0].target, Target::Run("exec echo hi!".into()));
        let mut p = palette(PaletteMode::Help);
        typed(&mut p, "!");
        assert_eq!(p.palette_mode(), Some((PaletteMode::Help, "!")));
    }

    #[test]
    fn a_typed_line_runs_or_says_why_not() {
        let mut p = palette(PaletteMode::Command);
        typed(&mut p, "workspace 7");
        let v = p.visible();
        assert_eq!(v[0].target, Target::Run("workspace 7".into()));
        // The name still filters the list under it.
        assert_eq!(v.len(), 2);
        assert_eq!(
            key(&mut p, KeyCode::Enter),
            Outcome::Accept(Target::Run("workspace 7".into()))
        );
        let mut p = palette(PaletteMode::Command);
        typed(&mut p, "workspace 0");
        let v = p.visible();
        assert_eq!(v[0].target, Target::Invalid);
        assert!(v[0].label.contains("is not a workspace"), "{}", v[0].label);
        assert_eq!(key(&mut p, KeyCode::Enter), Outcome::Open);
        // An action outside the catalogue is refused by name.
        let mut p = palette(PaletteMode::Command);
        typed(&mut p, "fcous left");
        assert!(p.visible()[0].label.contains("unknown action `fcous`"));
    }

    fn with_profiles(p: &mut Picker) {
        p.arg_values = vec![(
            "profile".into(),
            vec![
                ArgValue::new("main"),
                ArgValue {
                    current: true,
                    ..ArgValue::new("mobile")
                },
                ArgValue::new("mobile_nested"),
                ArgValue::new("none"),
            ],
        )];
    }

    #[test]
    fn an_actions_argument_is_offered_as_it_is_typed() {
        // A space after the name lists every value, the one in use marked.
        let mut p = palette(PaletteMode::Command);
        with_profiles(&mut p);
        typed(&mut p, "profile ");
        let v = p.visible();
        let labels: Vec<&str> = v.iter().take(4).map(|it| it.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "profile main",
                "profile mobile",
                "profile mobile_nested",
                "profile none"
            ]
        );
        assert!(v[1].current && !v[0].current);
        // Typing narrows them, above the line as typed.
        typed(&mut p, "mo");
        let v = p.visible();
        assert_eq!(v[0].target, Target::Run("profile mobile".into()));
        assert_eq!(v[1].target, Target::Run("profile mobile_nested".into()));
        assert_eq!(v[2].target, Target::Run("profile mo".into()));
        assert_eq!(
            key(&mut p, KeyCode::Enter),
            Outcome::Accept(Target::Run("profile mobile".into()))
        );
    }

    #[test]
    fn a_value_typed_whole_runs_before_a_longer_one() {
        let mut p = palette(PaletteMode::Command);
        with_profiles(&mut p);
        typed(&mut p, "profile mobile");
        let v = p.visible();
        assert_eq!(v[0].target, Target::Run("profile mobile".into()));
        assert_eq!(v[1].target, Target::Run("profile mobile_nested".into()));
        // Nothing left to offer: the line as typed, as before.
        let mut p = palette(PaletteMode::Command);
        with_profiles(&mut p);
        typed(&mut p, "profile zen");
        assert_eq!(p.visible()[0].target, Target::Run("profile zen".into()));
        // An action without values is untouched by them.
        let mut p = palette(PaletteMode::Command);
        with_profiles(&mut p);
        typed(&mut p, "workspace 0");
        assert_eq!(p.visible()[0].target, Target::Invalid);
    }

    #[test]
    fn tab_puts_an_offered_value_in_the_line() {
        let mut p = palette(PaletteMode::Command);
        with_profiles(&mut p);
        typed(&mut p, "profile ma");
        key(&mut p, KeyCode::Tab);
        assert_eq!(p.query, ":profile main");
        assert_eq!(p.selected, 0);
        // The `>` prefix is kept.
        let mut p = palette(PaletteMode::Command);
        with_profiles(&mut p);
        p.query.set(">profile n");
        key(&mut p, KeyCode::Tab);
        assert_eq!(p.query, ">profile none");
    }
}
