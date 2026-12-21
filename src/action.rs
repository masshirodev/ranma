//! Actions a bind can trigger, spelled like Hyprland dispatchers: `"focus left"`,
//! `"workspace 3"`, `"resize right 5"`, `"exec nvim"`.
//!
//! Every name is checked at config load. An action that only fails when pressed is a
//! bind the user finds broken weeks later, in the middle of something else.

use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Where `snap` puts a float: a half, a quarter, or the middle at its own size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
}

impl Snap {
    const NAMES: [(&'static str, Snap); 9] = [
        ("left", Snap::Left),
        ("right", Snap::Right),
        ("top", Snap::Top),
        ("bottom", Snap::Bottom),
        ("top_left", Snap::TopLeft),
        ("top_right", Snap::TopRight),
        ("bottom_left", Snap::BottomLeft),
        ("bottom_right", Snap::BottomRight),
        ("center", Snap::Center),
    ];
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceTarget {
    /// 1-based, as the user counts them: `workspace 1` is the first.
    Index(u8),
    Next,
    Prev,
    /// The first workspace with no panes, like Hyprland's `workspace empty`.
    Empty,
    /// The one shown before this, in this session (tmux's `last-window`).
    Last,
}

/// What `column_width` sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnWidth {
    /// The next of `scroll_widths`, wrapping.
    Next,
    Prev,
    /// Full width, and back to the width it had.
    Full,
    Set(crate::strip::Width),
}

/// What `pipe_pane` was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipeTarget {
    Off,
    /// A shell command line that reads the output on its stdin.
    Command(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTarget {
    Name(String),
    Next,
    Prev,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    NewPane,
    /// Open a pane on this side of the focused one.
    NewPaneAt(Dir),
    ClosePane,
    Focus(Dir),
    /// Focus the next (or previous) pane of the workspace: its tiles in tree
    /// order, then its floats, wrapping.
    FocusCycle {
        forward: bool,
    },
    /// Focus the pane focused before this one, here (tmux's `last-pane`).
    FocusLast,
    /// Swap the focused pane with its neighbour in that direction.
    Move(Dir),
    /// Move a border of the focused pane this many cells in that direction.
    Resize(Dir, u16),
    ToggleSplit,
    /// In a strip (`layout = "scrolling"`): alone in its column, the focused
    /// pane joins the column on that side (`true`: the right); sharing one,
    /// it leaves into a new column there. niri's consume-or-expel.
    ConsumeOrExpel(bool),
    /// In a strip: the focused column's width.
    ColumnWidth(ColumnWidth),
    /// In a strip: centre the focused column in the view, once.
    CenterColumn,
    /// In a strip: focus the first (`false`) or last column.
    FocusColumn(bool),
    /// Trade places with the master: the first pane of the tree (the one on the
    /// left in layout "master"); the master trades with the next one.
    SwapMaster,
    /// Mark or unmark the focused pane for synchronized input.
    SyncToggle,
    /// Unmark every pane.
    SyncClear,
    /// Give every split in the workspace equal shares.
    Equalize,
    /// Rebuild the workspace's tiles into one of tmux's preset layouts.
    SelectLayout(crate::layout::Preset),
    /// The preset after the one the workspace showed last (tmux's `Space`).
    NextLayout,
    /// Save the workspace's tiles as a layout; without a name, ask for one.
    SaveLayout(Option<String>),
    /// Apply a layout to the workspace; without a name, pick one.
    LoadLayout(Option<String>),
    /// Give this workspace a layout of its own over the `layout` setting, or
    /// `default` to follow the setting again; without an argument, pick one.
    WorkspaceLayout(Option<LayoutPick>),
    /// Bring back the snapshot this server set aside when it started: each
    /// command typed and waiting, or run (`restore run`).
    Restore {
        run: bool,
    },
    ToggleFloating,
    /// Size the focused pane as a float, in percent of the workspace (width,
    /// height), keeping its centre. A tile is floated first.
    FloatSize(u8, u8),
    /// Put the focused pane, floated first if it tiles, on a half, a quarter, or
    /// in the middle.
    Snap(Snap),
    /// Raise the next floating pane, cycling through the pile.
    CycleFloats,
    /// Pull ranma's source and install it, in a floating pane.
    Update,
    /// Leave this terminal; the server and everything in it keep running.
    Detach,
    /// List the ranma servers; Enter moves this terminal to one.
    ServerSwitcher,
    /// Move this terminal to the server with this name (`ranma ls` lists them).
    Attach(String),
    /// Use a `ranma.profile` over the base configuration; `None` goes back to it.
    Profile(Option<String>),
    /// Show (`Some(true)`), hide or flip a `ranma.toolbar`.
    Toolbar(String, Option<bool>),
    /// Type this chord into the focused pane, as if pressed there: what a
    /// phone's keyboard cannot type. Binds are not looked up.
    Send(crate::keys::Chord),
    /// Hold a modifier for the next key; tapped twice quickly, until tapped
    /// again.
    Latch(Latch),
    /// The focused pane's menu, with no pointer to open it at (a button, a key).
    PaneMenu,
    /// The workspaces of the shown session, filterable; a new name opens one.
    WorkspaceSwitcher,
    /// The themes, each shown as it is selected; Enter keeps one.
    ChooseTheme,
    ToggleGroup,
    GroupNext,
    GroupPrev,
    /// Toggle the focused pane fullscreen; `on` or `off` set it.
    Fullscreen(Option<bool>),
    Workspace(WorkspaceTarget),
    MoveToWorkspace(WorkspaceTarget),
    /// Move the pane without following it.
    MoveToWorkspaceSilent(WorkspaceTarget),
    /// Swap the current workspace, whole (its panes, name and layout), with
    /// another, and follow it there. To a number with nothing there, it
    /// moves; `next` and `prev` move it along the row.
    SwapWorkspace(WorkspaceTarget),
    /// Move every pane of the current workspace into another, and follow.
    MergeWorkspace(WorkspaceTarget),
    /// Close a workspace (the current one, without an argument): every pane
    /// in it, then its name and layout. The view stays where it is; asks
    /// first when a pane is running something other than its shell.
    CloseWorkspace(Option<WorkspaceTarget>),
    ScratchpadToggle,
    MoveToScratchpad,
    PaneSwitcher,
    SessionSwitcher,
    /// ranma's log (`journal`) in a float: the pager, or the editor with
    /// `logs_open = "editor"`, at its end.
    Logs,
    /// Every bind, filterable; Enter runs the selected one.
    Help,
    /// The same picker listing every action, bound or not, and running a typed one.
    CommandPalette,
    /// The settings panel: every option, edited in place. With it or a
    /// plugin's screen open, the keyboard moves between that and the panes.
    Settings,
    /// Move what the settings panel saved into files a person keeps: `files`
    /// writes a module and a theme of ranma's own to load, `merge` edits
    /// init.lua and the theme in use (after asking). Without one, ask which.
    ExportSettings(Option<crate::export::Mode>),
    /// Keyboard scrollback and selection (vi keys) in the focused pane.
    CopyMode,
    /// Copy mode's commands, its keys' actions (card c426): bound with
    /// `ranma.bind(key, action, { mode = "copy" })`. Run outside copy mode,
    /// each enters it first.
    CopyMove(CopyMotion),
    CopyPage(CopyPage),
    CopySelect(CopySelect),
    CopyYank,
    CopySearch {
        backward: bool,
    },
    CopyNext,
    CopyPrev,
    CopyExit,
    /// Label the links on the focused pane's screen; typing a label copies it,
    /// in capitals opens it.
    Hints,
    /// Watch the focused pane for silence: when it has printed and then stays
    /// quiet, say so (tmux's `monitor-silence`). Bare toggles with the
    /// `monitor_silence` setting; a number of seconds watches for that long a
    /// quiet; `off` stops.
    MonitorSilence(Option<Option<u32>>),
    /// Copy what the focused pane's program writes to a log file, or into a
    /// command (tmux's `pipe-pane`); bare toggles the log, `off` stops.
    PipePane(Option<PipeTarget>),
    /// The copies kept lately, newest first; Enter pastes one (tmux's
    /// `choose-buffer`).
    ChooseBuffer,
    /// Paste the `n`th newest copy into the focused pane (tmux's
    /// `paste-buffer`); 1 is the last.
    PasteBuffer(usize),
    /// Run a pane's command again, where it started, once it has ended and
    /// stayed (`remain_on_exit`).
    RespawnPane,
    /// Open again the pane closed last that is not reopened yet: a shell in
    /// its directory running its command (`closed`).
    ReopenPane,
    /// The panes closed by hand, newest first: Enter reopens one, Ctrl+O
    /// shows what it last showed.
    ClosedPanes,
    /// Enter a `ranma.mode`: WM mode with that mode's keys.
    Mode(String),
    /// Number the panes on screen; typing a number focuses that pane (tmux's
    /// `display-panes`).
    DisplayPanes,
    /// A side bar's rail opened into the sidebar, over the panes.
    Bar(BarAction),
    /// Search the focused pane's history (copy mode with the search prompt open).
    Search,
    /// Create a session (named, or numbered) and switch to it.
    NewSession(Option<String>),
    Session(SessionTarget),
    /// Send the current workspace, whole, to another session and follow it;
    /// without a target, pick the session (or type a new one).
    MoveWorkspaceToSession(Option<SessionTarget>),
    /// Colour the current session's focused border, active workspace and name
    /// in the bar; `None` goes back to the config's accent, else the theme's.
    SessionAccent(Option<crate::theme::Color>),
    /// Rename the current session; without a name, ask for one.
    RenameSession(Option<String>),
    /// Name the current workspace (an empty name clears it); without one, ask.
    RenameWorkspace(Option<String>),
    /// Clear a workspace's name (the current one, without a number): what a
    /// plugin uses, since `rename_workspace` names only the current one and
    /// asks when given no name.
    UnnameWorkspace(Option<u8>),
    /// Keep a workspace (the current one, without a number) out of the bar,
    /// the switcher and next/prev, or put it back.
    HideWorkspace(Option<u8>, bool),
    /// Name the focused pane, overriding its title (empty clears); without one, ask.
    RenamePane(Option<String>),
    /// Open a new pane running this command line.
    Exec(String),
    /// Click a bar module by name, as a click on it does: its `on_click`, or,
    /// while it shows the value of a ranma inside the focused pane, that
    /// ranma's (DESIGN.md, "A followed module's click is the inner's").
    ModuleClick(String),
    ExitMode,
    /// Enter WM mode as the leader does, or leave it when in it: the leader
    /// for a toolbar button, a mouse or a script.
    Leader,
    /// Send the leader chord itself to the focused program.
    SendLeader,
    /// Let the next tap open the phone's on-screen keyboard: mouse reporting
    /// goes off for a moment, since Termux opens it only for a tap no program
    /// is tracking (DESIGN.md, "A mobile view").
    Keyboard,
    /// Where a toolbar's buttons act while the focused pane holds another
    /// ranma: `Some(false)` follows the focus into it, `Some(true)` keeps them
    /// here, `None` toggles (DESIGN.md, "A toolbar acts where the focus is").
    ToolbarTarget(Option<bool>),
    /// Type the paths of the clipboard's copied files, else of its image, into
    /// the focused pane, uploaded first when the pane runs ssh (DESIGN.md,
    /// "Pasting files").
    PasteImage,
    ReloadConfig,
    /// Draw the theme's random background picks again.
    BackgroundShuffle,
    /// Quit ranma, closing every pane. Asks first unless `now` (`quit now`).
    Quit {
        now: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarAction {
    Open,
    Close,
    Toggle,
}

impl Action {
    /// Whether WM mode should end after this action when the bind does not say.
    ///
    /// Opening a pane, or summoning the scratchpad, ends it because the next thing
    /// you do is type there; focus, resize and move keep it because they come in runs.
    pub fn exits_mode_by_default(&self) -> bool {
        matches!(
            self,
            Action::NewPane
                | Action::NewPaneAt(_)
                | Action::ScratchpadToggle
                | Action::Exec(_)
                | Action::ModuleClick(_)
                | Action::ExitMode
                | Action::SendLeader
                | Action::PasteImage
                | Action::PaneSwitcher
                | Action::WorkspaceSwitcher
                | Action::ChooseTheme
                | Action::SaveLayout(_)
                | Action::LoadLayout(_)
                | Action::WorkspaceLayout(None)
                | Action::PaneMenu
                | Action::SessionSwitcher
                | Action::Help
                | Action::CommandPalette
                | Action::Settings
                | Action::ExportSettings(_)
                | Action::CopyMode
                | Action::Hints
                | Action::ChooseBuffer
                | Action::PasteBuffer(_)
                | Action::DisplayPanes
                | Action::Bar(_)
                | Action::Search
                | Action::NewSession(_)
                | Action::MoveWorkspaceToSession(_)
                | Action::RenameSession(_)
                | Action::RenameWorkspace(_)
                | Action::RenamePane(_)
                | Action::Quit { .. }
                | Action::Update
                | Action::Detach
                | Action::ServerSwitcher
                | Action::Attach(_)
        )
    }
}

/// What `workspace_layout` is given: a layout, or `default` for the setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutPick {
    Setting,
    Named(crate::config::Layout),
}

impl fmt::Display for LayoutPick {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutPick::Setting => f.write_str("default"),
            LayoutPick::Named(l) => f.write_str(l.name()),
        }
    }
}

/// A modifier a `latch` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Latch {
    Ctrl,
    Alt,
    Shift,
}

impl Latch {
    pub fn name(self) -> &'static str {
        match self {
            Latch::Ctrl => "ctrl",
            Latch::Alt => "alt",
            Latch::Shift => "shift",
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ActionError {
    #[error("unknown action `{0}`")]
    Unknown(String),
    /// A name renames.rs lists as removed, with what to do instead.
    #[error("{0}")]
    Removed(String),
    #[error("`{action}` needs {expected}")]
    MissingArg {
        action: String,
        expected: &'static str,
    },
    #[error("`{action}`: `{arg}` is not {expected}")]
    BadArg {
        action: String,
        arg: String,
        expected: &'static str,
    },
    #[error("`{0}` takes no argument")]
    UnexpectedArg(String),
}

/// Every action by name, with what it takes: `<...>` is required, `[...]`
/// optional, empty is nothing. The command palette lists these, so an action
/// missing here can be bound but not found; a test holds the two together.
/// Where `copy_move` goes: vi's motions, by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyMotion {
    Left,
    Down,
    Up,
    Right,
    WordNext,
    WordPrev,
    WordEnd,
    BigWordNext,
    BigWordPrev,
    BigWordEnd,
    LineStart,
    LineEnd,
    FirstChar,
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    Bracket,
    Top,
    Bottom,
}

impl CopyMotion {
    pub const NAMES: [(&'static str, CopyMotion); 19] = [
        ("left", CopyMotion::Left),
        ("down", CopyMotion::Down),
        ("up", CopyMotion::Up),
        ("right", CopyMotion::Right),
        ("word_next", CopyMotion::WordNext),
        ("word_prev", CopyMotion::WordPrev),
        ("word_end", CopyMotion::WordEnd),
        ("bigword_next", CopyMotion::BigWordNext),
        ("bigword_prev", CopyMotion::BigWordPrev),
        ("bigword_end", CopyMotion::BigWordEnd),
        ("line_start", CopyMotion::LineStart),
        ("line_end", CopyMotion::LineEnd),
        ("first_char", CopyMotion::FirstChar),
        ("screen_top", CopyMotion::ScreenTop),
        ("screen_middle", CopyMotion::ScreenMiddle),
        ("screen_bottom", CopyMotion::ScreenBottom),
        ("bracket", CopyMotion::Bracket),
        ("top", CopyMotion::Top),
        ("bottom", CopyMotion::Bottom),
    ];
    const ALL: &'static str = "left, down, up, right, word_next, word_prev, word_end, bigword_next, bigword_prev, bigword_end, line_start, line_end, first_char, screen_top, screen_middle, screen_bottom, bracket, top or bottom";
}

/// How far `copy_page` scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyPage {
    Up,
    Down,
    HalfUp,
    HalfDown,
}

/// What `copy_select` selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopySelect {
    Char,
    Line,
    Block,
}

pub const CATALOGUE: &[(&str, &str)] = &[
    ("new_pane", "[left|right|up|down]"),
    ("close_pane", ""),
    ("focus", "<left|right|up|down|next|prev|last>"),
    ("move", "<left|right|up|down>"),
    ("resize", "<left|right|up|down> [cells]"),
    ("toggle_split", ""),
    ("equalize", ""),
    (
        "select_layout",
        "<even-horizontal|even-vertical|main-horizontal|main-vertical|tiled>",
    ),
    ("next_layout", ""),
    ("save_layout", "[name]"),
    ("load_layout", "[name]"),
    (
        "workspace_layout",
        "[dwindle|manual|master|monocle|scrolling|default]",
    ),
    ("restore", "[run]"),
    ("swap_master", ""),
    ("consume_or_expel", "<left|right>"),
    ("column_width", "<next|prev|full|1/2|cells>"),
    ("center_column", ""),
    ("focus_column", "<first|last>"),
    ("sync_toggle", ""),
    ("sync_clear", ""),
    ("toggle_floating", ""),
    ("float_size", "<width%> [height%]"),
    (
        "snap",
        "<left|right|top|bottom|top_left|top_right|bottom_left|bottom_right|center>",
    ),
    ("cycle_floats", ""),
    ("toggle_group", ""),
    ("group_next", ""),
    ("group_prev", ""),
    ("fullscreen", ""),
    ("workspace", "<1-99|next|prev|empty|last>"),
    ("move_to_workspace", "<1-99|next|prev|empty|last>"),
    ("move_to_workspace_silent", "<1-99|next|prev|empty|last>"),
    ("swap_workspace", "<1-99|next|prev|empty|last>"),
    ("merge_workspace", "<1-99|next|prev|last>"),
    ("close_workspace", "[1-99|next|prev|last]"),
    ("scratchpad_toggle", ""),
    ("move_to_scratchpad", ""),
    ("pane_switcher", ""),
    ("logs", ""),
    ("session_switcher", ""),
    ("help", ""),
    ("command_palette", ""),
    ("settings", ""),
    ("export_settings", "[files|merge]"),
    ("copy_mode", ""),
    (
        "copy_move",
        "<left|down|up|right|word_next|word_prev|word_end|bigword_next|bigword_prev|bigword_end|line_start|line_end|first_char|screen_top|screen_middle|screen_bottom|bracket|top|bottom>",
    ),
    ("copy_page", "<up|down|half_up|half_down>"),
    ("copy_select", "<char|line|block>"),
    ("copy_yank", ""),
    ("copy_search", "<forward|backward>"),
    ("copy_next", ""),
    ("copy_prev", ""),
    ("copy_exit", ""),
    ("hints", ""),
    ("display_panes", ""),
    ("bar", "<open|close|toggle>"),
    ("mode", "<name>"),
    ("respawn_pane", ""),
    ("reopen_pane", ""),
    ("closed_panes", ""),
    ("choose_buffer", ""),
    ("pipe_pane", "[off|command line]"),
    ("paste_buffer", "[n]"),
    ("monitor_silence", "[seconds|off]"),
    ("search", ""),
    ("new_session", "[name]"),
    ("session", "<name|next|prev>"),
    ("rename_session", "[name]"),
    ("session_accent", "<#rrggbb|colour|none>"),
    ("move_workspace_to_session", "[name|next|prev]"),
    ("rename_workspace", "[name]"),
    ("unname_workspace", "[n]"),
    ("hide_workspace", "[n]"),
    ("show_workspace", "[n]"),
    ("rename_pane", "[name]"),
    ("exec", "<command line>"),
    ("module_click", "<module>"),
    ("exit_mode", ""),
    ("leader", ""),
    ("send_leader", ""),
    ("keyboard", ""),
    ("toolbar_target", "[follow|here|toggle]"),
    ("paste_image", ""),
    ("reload_config", ""),
    ("background_shuffle", ""),
    ("update", ""),
    ("detach", ""),
    ("server_switcher", ""),
    ("attach", "<server>"),
    ("profile", "<name|none>"),
    ("toolbar", "<name> [on|off|toggle]"),
    ("send", "<key chord>"),
    ("pane_menu", ""),
    ("workspace_switcher", ""),
    ("choose_theme", ""),
    ("latch", "<ctrl|alt|shift>"),
    ("quit", "[now]"),
];

/// The actions a toolbar button sends into the ranma in the focused pane
/// (`toolbar_target`), by name: what a thumb does to panes and workspaces,
/// and nothing that runs a command, changes configuration or ends anything
/// but a pane. A ranma reports this list, and runs a forwarded action only
/// when its name is here, so an outer cannot make it `exec`.
pub const FORWARDED: &[&str] = &[
    "new_pane",
    "close_pane",
    "focus",
    "move",
    "toggle_split",
    "equalize",
    "next_layout",
    "toggle_floating",
    "cycle_floats",
    "toggle_group",
    "group_next",
    "group_prev",
    "fullscreen",
    "workspace",
    "scratchpad_toggle",
    "pane_menu",
    "pane_switcher",
    "workspace_switcher",
    "copy_mode",
    "hints",
    "search",
    "help",
    "leader",
    "exit_mode",
    "logs",
];

impl Action {
    /// The action's name, without its arguments (`focus` for `focus next`).
    pub fn name(&self) -> String {
        let s = self.to_string();
        s.split(' ').next().unwrap_or_default().to_string()
    }

    /// Whether a toolbar sends it into a ranma inside ([`FORWARDED`]).
    pub fn forwarded(&self) -> bool {
        FORWARDED.contains(&self.name().as_str())
    }
}

/// Whether an action from the catalogue cannot run without an argument.
pub fn needs_arg(hint: &str) -> bool {
    hint.starts_with('<')
}

/// The words a catalogue hint offers as they are, by argument: `<a|b>` and
/// `[a|b]` are one argument each, and a placeholder (`name`, `cells`,
/// `1-99`, `width%`) is left out, since what it stands for is not a word to
/// type. `toolbar`'s `<name> [on|off|toggle]` is `[[], [on, off, toggle]]`.
pub fn hint_choices(hint: &str) -> Vec<Vec<&str>> {
    const PLACEHOLDERS: &[&str] = &[
        "name", "cells", "n", "seconds", "server", "module", "colour", "1-99",
    ];
    hint.split(['<', '['])
        .filter_map(|g| g.split_once(['>', ']']).map(|(inside, _)| inside))
        .map(|inside| {
            inside
                .split('|')
                .filter(|w| {
                    !w.is_empty() && !w.contains([' ', '%', '#']) && !PLACEHOLDERS.contains(w)
                })
                .collect()
        })
        .collect()
}

const DIR: &str = "a direction (left, right, up, down)";
const WS: &str = "a workspace (1-99, next, prev, empty, last)";

fn parse_dir(action: &str, arg: Option<&str>) -> Result<Dir, ActionError> {
    let arg = arg.ok_or(ActionError::MissingArg {
        action: action.into(),
        expected: DIR,
    })?;
    match arg {
        "left" | "l" => Ok(Dir::Left),
        "right" | "r" => Ok(Dir::Right),
        "up" | "u" => Ok(Dir::Up),
        "down" | "d" => Ok(Dir::Down),
        _ => Err(ActionError::BadArg {
            action: action.into(),
            arg: arg.into(),
            expected: DIR,
        }),
    }
}

/// A workspace as a bind spells it: `3`, `next`, `prev`, `empty`.
pub fn parse_workspace(s: &str) -> Result<WorkspaceTarget, ActionError> {
    parse_ws("workspace", Some(s))
}

fn parse_ws(action: &str, arg: Option<&str>) -> Result<WorkspaceTarget, ActionError> {
    let arg = arg.ok_or(ActionError::MissingArg {
        action: action.into(),
        expected: WS,
    })?;
    match arg {
        "next" | "+1" => Ok(WorkspaceTarget::Next),
        "prev" | "-1" => Ok(WorkspaceTarget::Prev),
        "empty" => Ok(WorkspaceTarget::Empty),
        "last" => Ok(WorkspaceTarget::Last),
        n => match n.parse::<u8>() {
            Ok(i @ 1..=99) => Ok(WorkspaceTarget::Index(i)),
            _ => Err(ActionError::BadArg {
                action: action.into(),
                arg: arg.into(),
                expected: WS,
            }),
        },
    }
}

impl FromStr for Action {
    type Err = ActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let (name, rest) = match s.split_once(char::is_whitespace) {
            Some((n, r)) => (n, Some(r.trim()).filter(|r| !r.is_empty())),
            None => (s, None),
        };
        let name = crate::renames::name(crate::renames::Kind::Action, name, "action")
            .map_err(ActionError::Removed)?;
        let name = name.as_ref();
        let mut words = rest.map(|r| r.split_whitespace()).into_iter().flatten();
        let first = words.next();
        let second = words.next();
        let no_arg = |a: Action| {
            if rest.is_some() {
                Err(ActionError::UnexpectedArg(name.into()))
            } else {
                Ok(a)
            }
        };

        match name {
            "new_pane" => match first {
                None => Ok(Action::NewPane),
                Some(_) => Ok(Action::NewPaneAt(parse_dir(name, first)?)),
            },
            "close_pane" => no_arg(Action::ClosePane),
            "focus" => match first {
                Some("next") => Ok(Action::FocusCycle { forward: true }),
                Some("prev") => Ok(Action::FocusCycle { forward: false }),
                Some("last") => Ok(Action::FocusLast),
                _ => Ok(Action::Focus(parse_dir(name, first)?)),
            },
            "move" => Ok(Action::Move(parse_dir(name, first)?)),
            "resize" => {
                let dir = parse_dir(name, first)?;
                let amount = match second {
                    None => 2,
                    Some(n) => {
                        n.parse::<u16>()
                            .ok()
                            .filter(|n| *n > 0)
                            .ok_or(ActionError::BadArg {
                                action: name.into(),
                                arg: n.into(),
                                expected: "a positive cell count",
                            })?
                    }
                };
                Ok(Action::Resize(dir, amount))
            }
            "toggle_split" => no_arg(Action::ToggleSplit),
            "equalize" => no_arg(Action::Equalize),
            "select_layout" => {
                const PRESETS: &str =
                    "even-horizontal, even-vertical, main-horizontal, main-vertical or tiled";
                match (first, second) {
                    (None, _) => Err(ActionError::MissingArg {
                        action: name.into(),
                        expected: PRESETS,
                    }),
                    (Some(p), None) => crate::layout::Preset::from_name(p)
                        .map(Action::SelectLayout)
                        .ok_or(ActionError::BadArg {
                            action: name.into(),
                            arg: p.into(),
                            expected: PRESETS,
                        }),
                    (Some(_), Some(_)) => Err(ActionError::BadArg {
                        action: name.into(),
                        arg: rest.unwrap_or_default().into(),
                        expected: PRESETS,
                    }),
                }
            }
            "next_layout" => no_arg(Action::NextLayout),
            "restore" => match rest {
                None => Ok(Action::Restore { run: false }),
                Some("run") => Ok(Action::Restore { run: true }),
                Some(other) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: other.into(),
                    expected: "nothing (commands wait on the prompt), or `run`",
                }),
            },
            "save_layout" | "load_layout" => {
                let named = match (first, second) {
                    (None, _) => None,
                    (Some(n), None) if crate::layouts::valid_name(n) => Some(n.to_string()),
                    _ => {
                        return Err(ActionError::BadArg {
                            action: name.into(),
                            arg: rest.unwrap_or_default().into(),
                            expected: "one layout name, without slashes or spaces",
                        });
                    }
                };
                Ok(if name == "save_layout" {
                    Action::SaveLayout(named)
                } else {
                    Action::LoadLayout(named)
                })
            }
            "workspace_layout" => {
                const LAYOUTS: &str =
                    "dwindle, manual, master, monocle, scrolling, or default for the setting";
                match (first, second) {
                    (None, _) => Ok(Action::WorkspaceLayout(None)),
                    (Some("default"), None) => {
                        Ok(Action::WorkspaceLayout(Some(LayoutPick::Setting)))
                    }
                    (Some(l), None) => crate::config::Layout::from_name(l)
                        .map(|l| Action::WorkspaceLayout(Some(LayoutPick::Named(l))))
                        .ok_or(ActionError::BadArg {
                            action: name.into(),
                            arg: l.into(),
                            expected: LAYOUTS,
                        }),
                    (Some(_), Some(_)) => Err(ActionError::BadArg {
                        action: name.into(),
                        arg: rest.unwrap_or_default().into(),
                        expected: LAYOUTS,
                    }),
                }
            }
            "swap_master" => no_arg(Action::SwapMaster),
            "consume_or_expel" => match (first, second) {
                (Some("left"), None) => Ok(Action::ConsumeOrExpel(false)),
                (Some("right"), None) => Ok(Action::ConsumeOrExpel(true)),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "left or right",
                }),
                _ => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "left or right",
                }),
            },
            "column_width" => {
                const WIDTHS: &str = "next, prev, full, a fraction such as 1/2, or cells";
                let arg = first.ok_or(ActionError::MissingArg {
                    action: name.into(),
                    expected: WIDTHS,
                })?;
                let bad = || ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: WIDTHS,
                };
                if second.is_some() {
                    return Err(bad());
                }
                Ok(Action::ColumnWidth(match arg {
                    "next" => ColumnWidth::Next,
                    "prev" => ColumnWidth::Prev,
                    "full" => ColumnWidth::Full,
                    other => {
                        let setting = match other.parse::<i64>() {
                            Ok(c) => crate::strip::WidthSetting::Cells(c),
                            Err(_) => crate::strip::WidthSetting::Text(other.into()),
                        };
                        // Cells are checked against scroll_min when it runs.
                        ColumnWidth::Set(setting.parse(1, "column_width").map_err(|_| bad())?)
                    }
                }))
            }
            "center_column" => no_arg(Action::CenterColumn),
            "focus_column" => match (first, second) {
                (Some("first"), None) => Ok(Action::FocusColumn(false)),
                (Some("last"), None) => Ok(Action::FocusColumn(true)),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "first or last",
                }),
                _ => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "first or last",
                }),
            },
            "sync_toggle" => no_arg(Action::SyncToggle),
            "sync_clear" => no_arg(Action::SyncClear),
            "toggle_floating" => no_arg(Action::ToggleFloating),
            "float_size" => {
                let pct = |arg: Option<&str>| -> Result<Option<u8>, ActionError> {
                    let Some(a) = arg else { return Ok(None) };
                    a.trim_end_matches('%')
                        .parse::<u8>()
                        .ok()
                        .filter(|n| (10..=100).contains(n))
                        .map(Some)
                        .ok_or(ActionError::BadArg {
                            action: name.into(),
                            arg: a.into(),
                            expected: "a percentage from 10 to 100",
                        })
                };
                let w = pct(first)?.ok_or(ActionError::MissingArg {
                    action: name.into(),
                    expected: "a width in percent (and optionally a height)",
                })?;
                let h = pct(second)?.unwrap_or(w);
                if words.next().is_some() {
                    return Err(ActionError::BadArg {
                        action: name.into(),
                        arg: rest.unwrap_or_default().into(),
                        expected: "a width and a height, nothing more",
                    });
                }
                Ok(Action::FloatSize(w, h))
            }
            "snap" => {
                const WHERE: &str = "left, right, top, bottom, top_left, top_right, bottom_left, bottom_right or center";
                let arg = first.ok_or(ActionError::MissingArg {
                    action: name.into(),
                    expected: WHERE,
                })?;
                Snap::NAMES
                    .iter()
                    .find(|(n, _)| *n == arg && second.is_none())
                    .map(|(_, s)| Action::Snap(*s))
                    .ok_or(ActionError::BadArg {
                        action: name.into(),
                        arg: rest.unwrap_or_default().into(),
                        expected: WHERE,
                    })
            }
            "cycle_floats" => no_arg(Action::CycleFloats),
            "update" => no_arg(Action::Update),
            "detach" => no_arg(Action::Detach),
            "server_switcher" => no_arg(Action::ServerSwitcher),
            "pane_menu" => no_arg(Action::PaneMenu),
            "workspace_switcher" => no_arg(Action::WorkspaceSwitcher),
            "choose_theme" => no_arg(Action::ChooseTheme),
            "toolbar" => match (first, second) {
                (Some(n), op) => {
                    let show = match op {
                        Some("on") => Some(true),
                        Some("off") => Some(false),
                        None | Some("toggle") => None,
                        Some(other) => {
                            return Err(ActionError::BadArg {
                                action: name.into(),
                                arg: other.into(),
                                expected: "on, off or toggle",
                            });
                        }
                    };
                    Ok(Action::Toolbar(n.to_string(), show))
                }
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "a toolbar name (from ranma.toolbar), then on, off or toggle",
                }),
            },
            "send" => match (first, second) {
                (Some(k), None) => k
                    .parse()
                    .map(Action::Send)
                    .map_err(|_| ActionError::BadArg {
                        action: name.into(),
                        arg: k.into(),
                        expected: "one key chord, as binds spell them (ctrl+c, esc, alt+.)",
                    }),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "a key chord (ctrl+c, esc, alt+.)",
                }),
                (Some(_), Some(_)) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "one key chord",
                }),
            },
            "latch" => match (first, second) {
                (Some("ctrl"), None) => Ok(Action::Latch(Latch::Ctrl)),
                (Some("alt"), None) => Ok(Action::Latch(Latch::Alt)),
                (Some("shift"), None) => Ok(Action::Latch(Latch::Shift)),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "ctrl, alt or shift",
                }),
                (Some(_), _) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "ctrl, alt or shift",
                }),
            },
            "profile" => match (first, second) {
                (Some("none"), None) => Ok(Action::Profile(None)),
                (Some(n), None) => Ok(Action::Profile(Some(n.to_string()))),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "a profile name (from ranma.profile) or none",
                }),
                (Some(_), Some(_)) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "one profile name, or none",
                }),
            },
            "attach" => match (first, second) {
                (Some(n), None) => Ok(Action::Attach(n.to_string())),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "a server name (as `ranma ls` shows)",
                }),
                (Some(_), Some(_)) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "one server name",
                }),
            },
            "toggle_group" => no_arg(Action::ToggleGroup),
            "group_next" => no_arg(Action::GroupNext),
            "group_prev" => no_arg(Action::GroupPrev),
            "fullscreen" => match (first, second) {
                (None, _) => Ok(Action::Fullscreen(None)),
                (Some("on"), None) => Ok(Action::Fullscreen(Some(true))),
                (Some("off"), None) => Ok(Action::Fullscreen(Some(false))),
                _ => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "nothing (toggle), `on` or `off`",
                }),
            },
            "workspace" => Ok(Action::Workspace(parse_ws(name, first)?)),
            "move_to_workspace" => Ok(Action::MoveToWorkspace(parse_ws(name, first)?)),
            "move_to_workspace_silent" => Ok(Action::MoveToWorkspaceSilent(parse_ws(name, first)?)),
            "swap_workspace" => Ok(Action::SwapWorkspace(parse_ws(name, first)?)),
            "merge_workspace" => Ok(Action::MergeWorkspace(parse_ws(name, first)?)),
            // `empty` names a workspace with nothing to close.
            "close_workspace" => match (first, second) {
                (None, _) => Ok(Action::CloseWorkspace(None)),
                (Some("empty"), _) | (Some(_), Some(_)) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "nothing (this one), or a workspace (1-99, next, prev, last)",
                }),
                (Some(_), None) => Ok(Action::CloseWorkspace(Some(parse_ws(name, first)?))),
            },
            "scratchpad_toggle" => no_arg(Action::ScratchpadToggle),
            "move_to_scratchpad" => no_arg(Action::MoveToScratchpad),
            "pane_switcher" => no_arg(Action::PaneSwitcher),
            "logs" => no_arg(Action::Logs),
            "session_switcher" => no_arg(Action::SessionSwitcher),
            "help" => no_arg(Action::Help),
            "command_palette" => no_arg(Action::CommandPalette),
            "settings" => no_arg(Action::Settings),
            "export_settings" => match (first, second) {
                (None, _) => Ok(Action::ExportSettings(None)),
                (Some(m), None) => crate::export::Mode::NAMES
                    .iter()
                    .find(|(n, _)| *n == m)
                    .map(|(_, mode)| Action::ExportSettings(Some(*mode)))
                    .ok_or_else(|| ActionError::BadArg {
                        action: name.into(),
                        arg: m.into(),
                        expected: "files or merge",
                    }),
                (Some(_), Some(_)) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "files or merge",
                }),
            },
            "copy_mode" => no_arg(Action::CopyMode),
            "copy_move" => {
                let arg = first.ok_or(ActionError::MissingArg {
                    action: name.into(),
                    expected: CopyMotion::ALL,
                })?;
                CopyMotion::NAMES
                    .iter()
                    .find(|(n, _)| *n == arg && second.is_none())
                    .map(|(_, m)| Action::CopyMove(*m))
                    .ok_or(ActionError::BadArg {
                        action: name.into(),
                        arg: rest.unwrap_or_default().into(),
                        expected: CopyMotion::ALL,
                    })
            }
            "copy_page" => {
                const WHAT: &str = "up, down, half_up or half_down";
                let p = match (first, second) {
                    (Some("up"), None) => CopyPage::Up,
                    (Some("down"), None) => CopyPage::Down,
                    (Some("half_up"), None) => CopyPage::HalfUp,
                    (Some("half_down"), None) => CopyPage::HalfDown,
                    (None, _) => {
                        return Err(ActionError::MissingArg {
                            action: name.into(),
                            expected: WHAT,
                        });
                    }
                    _ => {
                        return Err(ActionError::BadArg {
                            action: name.into(),
                            arg: rest.unwrap_or_default().into(),
                            expected: WHAT,
                        });
                    }
                };
                Ok(Action::CopyPage(p))
            }
            "copy_select" => {
                const WHAT: &str = "char, line or block";
                let k = match (first, second) {
                    (Some("char"), None) => CopySelect::Char,
                    (Some("line"), None) => CopySelect::Line,
                    (Some("block"), None) => CopySelect::Block,
                    (None, _) => {
                        return Err(ActionError::MissingArg {
                            action: name.into(),
                            expected: WHAT,
                        });
                    }
                    _ => {
                        return Err(ActionError::BadArg {
                            action: name.into(),
                            arg: rest.unwrap_or_default().into(),
                            expected: WHAT,
                        });
                    }
                };
                Ok(Action::CopySelect(k))
            }
            "copy_yank" => no_arg(Action::CopyYank),
            "copy_search" => match (first, second) {
                (Some("forward"), None) => Ok(Action::CopySearch { backward: false }),
                (Some("backward"), None) => Ok(Action::CopySearch { backward: true }),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "forward or backward",
                }),
                _ => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "forward or backward",
                }),
            },
            "copy_next" => no_arg(Action::CopyNext),
            "copy_prev" => no_arg(Action::CopyPrev),
            "copy_exit" => no_arg(Action::CopyExit),
            "hints" => no_arg(Action::Hints),
            "display_panes" => no_arg(Action::DisplayPanes),
            "bar" => match (first, second) {
                (Some("open"), None) => Ok(Action::Bar(BarAction::Open)),
                (Some("close"), None) => Ok(Action::Bar(BarAction::Close)),
                (Some("toggle"), None) => Ok(Action::Bar(BarAction::Toggle)),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "open, close or toggle",
                }),
                _ => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "open, close or toggle",
                }),
            },
            "mode" => match (first, second) {
                (Some(n), None) => Ok(Action::Mode(n.to_string())),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "a mode's name (from ranma.mode)",
                }),
                (Some(_), Some(_)) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "one mode name",
                }),
            },
            "respawn_pane" => no_arg(Action::RespawnPane),
            "reopen_pane" => no_arg(Action::ReopenPane),
            "closed_panes" => no_arg(Action::ClosedPanes),
            "choose_buffer" => no_arg(Action::ChooseBuffer),
            "pipe_pane" => Ok(Action::PipePane(rest.map(|r| match r {
                "off" => PipeTarget::Off,
                cmd => PipeTarget::Command(cmd.to_string()),
            }))),
            "paste_buffer" => match (first, second) {
                (None, _) => Ok(Action::PasteBuffer(1)),
                (Some(n), None) => n
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=crate::app::BUFFERS_MAX).contains(n))
                    .map(Action::PasteBuffer)
                    .ok_or(ActionError::BadArg {
                        action: name.into(),
                        arg: n.into(),
                        expected: "which copy, 1 (the last) up to buffers_kept (at most 1000)",
                    }),
                (Some(_), Some(_)) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "one number",
                }),
            },
            "monitor_silence" => match (first, second) {
                (None, _) => Ok(Action::MonitorSilence(None)),
                (Some("off"), None) => Ok(Action::MonitorSilence(Some(None))),
                (Some(n), None) => n
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=86_400).contains(n))
                    .map(|n| Action::MonitorSilence(Some(Some(n))))
                    .ok_or(ActionError::BadArg {
                        action: name.into(),
                        arg: n.into(),
                        expected: "seconds (1-86400) or off",
                    }),
                (Some(_), Some(_)) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "seconds (1-86400) or off",
                }),
            },
            "search" => no_arg(Action::Search),
            "new_session" => Ok(Action::NewSession(rest.map(str::to_string))),
            "rename_session" => Ok(Action::RenameSession(rest.map(str::to_string))),
            "session_accent" => match rest {
                None => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "a colour (#rrggbb, 0-255, an ANSI name) or none",
                }),
                Some("none") => Ok(Action::SessionAccent(None)),
                Some(c) => c
                    .parse()
                    .map(|c| Action::SessionAccent(Some(c)))
                    .map_err(|_| ActionError::BadArg {
                        action: name.into(),
                        arg: c.into(),
                        expected: "a colour (#rrggbb, 0-255, an ANSI name) or none",
                    }),
            },
            "rename_workspace" => Ok(Action::RenameWorkspace(rest.map(str::to_string))),
            "unname_workspace" => match (first, second) {
                (None, _) => Ok(Action::UnnameWorkspace(None)),
                (Some(n), None) => n
                    .parse::<u8>()
                    .ok()
                    .filter(|n| *n >= 1)
                    .map(|n| Action::UnnameWorkspace(Some(n)))
                    .ok_or(ActionError::BadArg {
                        action: name.into(),
                        arg: n.into(),
                        expected: "a workspace number, 1-255",
                    }),
                _ => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "one workspace number",
                }),
            },
            "hide_workspace" | "show_workspace" => {
                let hide = name == "hide_workspace";
                match (first, second) {
                    (None, _) => Ok(Action::HideWorkspace(None, hide)),
                    (Some(n), None) => n
                        .parse::<u8>()
                        .ok()
                        .filter(|n| *n >= 1)
                        .map(|n| Action::HideWorkspace(Some(n), hide))
                        .ok_or(ActionError::BadArg {
                            action: name.into(),
                            arg: n.into(),
                            expected: "a workspace number, 1-255",
                        }),
                    _ => Err(ActionError::BadArg {
                        action: name.into(),
                        arg: rest.unwrap_or_default().into(),
                        expected: "one workspace number",
                    }),
                }
            }
            "rename_pane" => Ok(Action::RenamePane(rest.map(str::to_string))),
            "session" => {
                rest.map(|r| Action::Session(parse_session(r)))
                    .ok_or(ActionError::MissingArg {
                        action: name.into(),
                        expected: "a session name, next or prev",
                    })
            }
            "move_workspace_to_session" => {
                Ok(Action::MoveWorkspaceToSession(rest.map(parse_session)))
            }
            "exec" => {
                rest.map(|cmd| Action::Exec(cmd.to_string()))
                    .ok_or(ActionError::MissingArg {
                        action: name.into(),
                        expected: "a command line",
                    })
            }
            "module_click" => match (first, second) {
                (Some(m), None) => Ok(Action::ModuleClick(m.to_string())),
                (None, _) => Err(ActionError::MissingArg {
                    action: name.into(),
                    expected: "a bar module's name",
                }),
                (Some(_), Some(_)) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: rest.unwrap_or_default().into(),
                    expected: "one module name",
                }),
            },
            "exit_mode" => no_arg(Action::ExitMode),
            "leader" => no_arg(Action::Leader),
            "send_leader" => no_arg(Action::SendLeader),
            "keyboard" => no_arg(Action::Keyboard),
            "toolbar_target" => match rest {
                None | Some("toggle") => Ok(Action::ToolbarTarget(None)),
                Some("follow") => Ok(Action::ToolbarTarget(Some(false))),
                Some("here") => Ok(Action::ToolbarTarget(Some(true))),
                Some(other) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: other.into(),
                    expected: "follow, here or toggle",
                }),
            },
            "paste_image" => no_arg(Action::PasteImage),
            "reload_config" => no_arg(Action::ReloadConfig),
            "background_shuffle" => no_arg(Action::BackgroundShuffle),
            "quit" => match rest {
                None => Ok(Action::Quit { now: false }),
                Some("now") => Ok(Action::Quit { now: true }),
                Some(other) => Err(ActionError::BadArg {
                    action: name.into(),
                    arg: other.into(),
                    expected: "nothing, or `now` to skip the question",
                }),
            },
            _ => Err(ActionError::Unknown(name.into())),
        }
    }
}

fn parse_session(s: &str) -> SessionTarget {
    match s {
        "next" => SessionTarget::Next,
        "prev" => SessionTarget::Prev,
        name => SessionTarget::Name(name.to_string()),
    }
}

impl fmt::Display for SessionTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionTarget::Name(n) => f.write_str(n),
            SessionTarget::Next => f.write_str("next"),
            SessionTarget::Prev => f.write_str("prev"),
        }
    }
}

impl fmt::Display for Dir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Dir::Left => "left",
            Dir::Right => "right",
            Dir::Up => "up",
            Dir::Down => "down",
        })
    }
}

impl fmt::Display for WorkspaceTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkspaceTarget::Index(i) => write!(f, "{i}"),
            WorkspaceTarget::Next => f.write_str("next"),
            WorkspaceTarget::Prev => f.write_str("prev"),
            WorkspaceTarget::Empty => f.write_str("empty"),
            WorkspaceTarget::Last => f.write_str("last"),
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::NewPane => f.write_str("new_pane"),
            Action::NewPaneAt(d) => write!(f, "new_pane {d}"),
            Action::ClosePane => f.write_str("close_pane"),
            Action::Focus(d) => write!(f, "focus {d}"),
            Action::FocusCycle { forward: true } => f.write_str("focus next"),
            Action::FocusCycle { forward: false } => f.write_str("focus prev"),
            Action::FocusLast => f.write_str("focus last"),
            Action::Move(d) => write!(f, "move {d}"),
            Action::Resize(d, n) => write!(f, "resize {d} {n}"),
            Action::ToggleSplit => f.write_str("toggle_split"),
            Action::Equalize => f.write_str("equalize"),
            Action::SelectLayout(p) => write!(f, "select_layout {}", p.name()),
            Action::NextLayout => f.write_str("next_layout"),
            Action::SaveLayout(None) => f.write_str("save_layout"),
            Action::SaveLayout(Some(n)) => write!(f, "save_layout {n}"),
            Action::LoadLayout(None) => f.write_str("load_layout"),
            Action::LoadLayout(Some(n)) => write!(f, "load_layout {n}"),
            Action::WorkspaceLayout(None) => f.write_str("workspace_layout"),
            Action::WorkspaceLayout(Some(p)) => write!(f, "workspace_layout {p}"),
            Action::Restore { run: false } => f.write_str("restore"),
            Action::Restore { run: true } => f.write_str("restore run"),
            Action::SwapMaster => f.write_str("swap_master"),
            Action::ConsumeOrExpel(right) => write!(
                f,
                "consume_or_expel {}",
                if *right { "right" } else { "left" }
            ),
            Action::ColumnWidth(ColumnWidth::Next) => f.write_str("column_width next"),
            Action::ColumnWidth(ColumnWidth::Prev) => f.write_str("column_width prev"),
            Action::ColumnWidth(ColumnWidth::Full) => f.write_str("column_width full"),
            Action::ColumnWidth(ColumnWidth::Set(w)) => write!(f, "column_width {w}"),
            Action::CenterColumn => f.write_str("center_column"),
            Action::FocusColumn(last) => {
                write!(f, "focus_column {}", if *last { "last" } else { "first" })
            }
            Action::SyncToggle => f.write_str("sync_toggle"),
            Action::SyncClear => f.write_str("sync_clear"),
            Action::ToggleFloating => f.write_str("toggle_floating"),
            Action::FloatSize(w, h) => write!(f, "float_size {w} {h}"),
            Action::Snap(s) => {
                let name = Snap::NAMES.iter().find(|(_, v)| v == s).map(|(n, _)| *n);
                write!(f, "snap {}", name.unwrap_or("center"))
            }
            Action::CycleFloats => f.write_str("cycle_floats"),
            Action::Update => f.write_str("update"),
            Action::Detach => f.write_str("detach"),
            Action::ServerSwitcher => f.write_str("server_switcher"),
            Action::Attach(n) => write!(f, "attach {n}"),
            Action::Toolbar(n, None) => write!(f, "toolbar {n} toggle"),
            Action::Toolbar(n, Some(true)) => write!(f, "toolbar {n} on"),
            Action::Toolbar(n, Some(false)) => write!(f, "toolbar {n} off"),
            Action::Send(c) => write!(f, "send {c}"),
            Action::PaneMenu => f.write_str("pane_menu"),
            Action::WorkspaceSwitcher => f.write_str("workspace_switcher"),
            Action::ChooseTheme => f.write_str("choose_theme"),
            Action::Latch(m) => write!(f, "latch {}", m.name()),
            Action::Profile(None) => f.write_str("profile none"),
            Action::Profile(Some(n)) => write!(f, "profile {n}"),
            Action::ToggleGroup => f.write_str("toggle_group"),
            Action::GroupNext => f.write_str("group_next"),
            Action::GroupPrev => f.write_str("group_prev"),
            Action::Fullscreen(None) => f.write_str("fullscreen"),
            Action::Fullscreen(Some(true)) => f.write_str("fullscreen on"),
            Action::Fullscreen(Some(false)) => f.write_str("fullscreen off"),
            Action::Workspace(w) => write!(f, "workspace {w}"),
            Action::MoveToWorkspace(w) => write!(f, "move_to_workspace {w}"),
            Action::MoveToWorkspaceSilent(w) => write!(f, "move_to_workspace_silent {w}"),
            Action::SwapWorkspace(w) => write!(f, "swap_workspace {w}"),
            Action::MergeWorkspace(w) => write!(f, "merge_workspace {w}"),
            Action::CloseWorkspace(None) => f.write_str("close_workspace"),
            Action::CloseWorkspace(Some(w)) => write!(f, "close_workspace {w}"),
            Action::ScratchpadToggle => f.write_str("scratchpad_toggle"),
            Action::MoveToScratchpad => f.write_str("move_to_scratchpad"),
            Action::PaneSwitcher => f.write_str("pane_switcher"),
            Action::Logs => f.write_str("logs"),
            Action::SessionSwitcher => f.write_str("session_switcher"),
            Action::Help => f.write_str("help"),
            Action::CommandPalette => f.write_str("command_palette"),
            Action::Settings => f.write_str("settings"),
            Action::ExportSettings(None) => f.write_str("export_settings"),
            Action::ExportSettings(Some(m)) => write!(f, "export_settings {}", m.name()),
            Action::CopyMode => f.write_str("copy_mode"),
            Action::CopyMove(m) => {
                let n = CopyMotion::NAMES
                    .iter()
                    .find(|(_, x)| x == m)
                    .map(|(n, _)| *n)
                    .unwrap_or("left");
                write!(f, "copy_move {n}")
            }
            Action::CopyPage(p) => write!(
                f,
                "copy_page {}",
                match p {
                    CopyPage::Up => "up",
                    CopyPage::Down => "down",
                    CopyPage::HalfUp => "half_up",
                    CopyPage::HalfDown => "half_down",
                }
            ),
            Action::CopySelect(k) => write!(
                f,
                "copy_select {}",
                match k {
                    CopySelect::Char => "char",
                    CopySelect::Line => "line",
                    CopySelect::Block => "block",
                }
            ),
            Action::CopyYank => f.write_str("copy_yank"),
            Action::CopySearch { backward } => write!(
                f,
                "copy_search {}",
                if *backward { "backward" } else { "forward" }
            ),
            Action::CopyNext => f.write_str("copy_next"),
            Action::CopyPrev => f.write_str("copy_prev"),
            Action::CopyExit => f.write_str("copy_exit"),
            Action::Hints => f.write_str("hints"),
            Action::DisplayPanes => f.write_str("display_panes"),
            Action::Bar(BarAction::Open) => f.write_str("bar open"),
            Action::Bar(BarAction::Close) => f.write_str("bar close"),
            Action::Bar(BarAction::Toggle) => f.write_str("bar toggle"),
            Action::Mode(n) => write!(f, "mode {n}"),
            Action::RespawnPane => f.write_str("respawn_pane"),
            Action::ReopenPane => f.write_str("reopen_pane"),
            Action::ClosedPanes => f.write_str("closed_panes"),
            Action::ChooseBuffer => f.write_str("choose_buffer"),
            Action::PipePane(None) => f.write_str("pipe_pane"),
            Action::PipePane(Some(PipeTarget::Off)) => f.write_str("pipe_pane off"),
            Action::PipePane(Some(PipeTarget::Command(c))) => write!(f, "pipe_pane {c}"),
            Action::PasteBuffer(1) => f.write_str("paste_buffer"),
            Action::PasteBuffer(n) => write!(f, "paste_buffer {n}"),
            Action::MonitorSilence(None) => f.write_str("monitor_silence"),
            Action::MonitorSilence(Some(None)) => f.write_str("monitor_silence off"),
            Action::MonitorSilence(Some(Some(n))) => write!(f, "monitor_silence {n}"),
            Action::Search => f.write_str("search"),
            Action::NewSession(None) => f.write_str("new_session"),
            Action::NewSession(Some(n)) => write!(f, "new_session {n}"),
            Action::SessionAccent(None) => f.write_str("session_accent none"),
            Action::SessionAccent(Some(c)) => write!(f, "session_accent {c}"),
            Action::RenameSession(None) => f.write_str("rename_session"),
            Action::RenameSession(Some(n)) => write!(f, "rename_session {n}"),
            Action::RenameWorkspace(None) => f.write_str("rename_workspace"),
            Action::RenameWorkspace(Some(n)) => write!(f, "rename_workspace {n}"),
            Action::UnnameWorkspace(None) => f.write_str("unname_workspace"),
            Action::UnnameWorkspace(Some(n)) => write!(f, "unname_workspace {n}"),
            Action::HideWorkspace(n, hide) => {
                f.write_str(if *hide {
                    "hide_workspace"
                } else {
                    "show_workspace"
                })?;
                match n {
                    Some(n) => write!(f, " {n}"),
                    None => Ok(()),
                }
            }
            Action::RenamePane(None) => f.write_str("rename_pane"),
            Action::RenamePane(Some(n)) => write!(f, "rename_pane {n}"),
            Action::Session(t) => write!(f, "session {t}"),
            Action::MoveWorkspaceToSession(None) => f.write_str("move_workspace_to_session"),
            Action::MoveWorkspaceToSession(Some(t)) => write!(f, "move_workspace_to_session {t}"),
            Action::Exec(cmd) => write!(f, "exec {cmd}"),
            Action::ModuleClick(m) => write!(f, "module_click {m}"),
            Action::ExitMode => f.write_str("exit_mode"),
            Action::Leader => f.write_str("leader"),
            Action::SendLeader => f.write_str("send_leader"),
            Action::Keyboard => f.write_str("keyboard"),
            Action::ToolbarTarget(None) => f.write_str("toolbar_target"),
            Action::ToolbarTarget(Some(false)) => f.write_str("toolbar_target follow"),
            Action::ToolbarTarget(Some(true)) => f.write_str("toolbar_target here"),
            Action::PasteImage => f.write_str("paste_image"),
            Action::ReloadConfig => f.write_str("reload_config"),
            Action::BackgroundShuffle => f.write_str("background_shuffle"),
            Action::Quit { now: false } => f.write_str("quit"),
            Action::Quit { now: true } => f.write_str("quit now"),
        }
    }
}

#[cfg(test)]
mod tests {

    /// What the palette offers from a hint is typed as offered, so each one
    /// must parse: a word in a hint the parser does not take would be a
    /// suggestion that fails.
    #[test]
    fn every_word_a_hint_offers_parses() {
        assert_eq!(
            hint_choices("<name> [on|off|toggle]"),
            vec![vec![], vec!["on", "off", "toggle"]]
        );
        assert_eq!(
            hint_choices("<width%> [height%]"),
            vec![Vec::<&str>::new(); 2]
        );
        assert_eq!(hint_choices(""), Vec::<Vec<&str>>::new());
        let mut offered = 0;
        for (name, hint) in CATALOGUE {
            let groups = hint_choices(hint);
            let Some(first) = groups.first() else {
                continue;
            };
            for w in first {
                let line = format!("{name} {w}");
                assert!(line.parse::<Action>().is_ok(), "{line}");
                offered += 1;
            }
            // A later argument after a first that is a placeholder, with a
            // stand-in for it (`toolbar x on`).
            for w in groups.iter().skip(1).flatten() {
                let line = format!("{name} x {w}");
                assert!(line.parse::<Action>().is_ok(), "{line}");
                offered += 1;
            }
        }
        assert!(offered > 50, "{offered}");
    }

    #[test]
    fn what_a_toolbar_sends_in_is_named_in_the_catalogue() {
        for name in FORWARDED {
            assert!(CATALOGUE.iter().any(|(n, _)| n == name), "{name}");
        }
        for a in ["focus next", "new_pane left", "workspace 3", "leader"] {
            assert!(a.parse::<Action>().unwrap().forwarded(), "{a}");
        }
        for a in [
            "exec true",
            "keyboard",
            "toolbar_target",
            "module_click x",
            "quit",
        ] {
            assert!(!a.parse::<Action>().unwrap().forwarded(), "{a}");
        }
        for a in [
            "toolbar_target",
            "toolbar_target follow",
            "toolbar_target here",
        ] {
            assert_eq!(a.parse::<Action>().unwrap().to_string(), a);
        }
        assert!("toolbar_target there".parse::<Action>().is_err());
    }
    use super::*;

    fn a(s: &str) -> Action {
        s.parse().unwrap()
    }

    #[test]
    fn parses_dispatchers_with_arguments() {
        assert_eq!(a("focus left"), Action::Focus(Dir::Left));
        assert_eq!(a("resize right"), Action::Resize(Dir::Right, 2));
        assert_eq!(a("resize up 5"), Action::Resize(Dir::Up, 5));
        assert_eq!(
            a("workspace 3"),
            Action::Workspace(WorkspaceTarget::Index(3))
        );
        assert_eq!(
            a("move_to_workspace_silent next"),
            Action::MoveToWorkspaceSilent(WorkspaceTarget::Next)
        );
        assert_eq!(
            a("exec nvim  -c 'set nu'"),
            Action::Exec("nvim  -c 'set nu'".into())
        );
        assert_eq!(
            a("module_click docker"),
            Action::ModuleClick("docker".into())
        );
        assert_eq!(a("module_click docker").to_string(), "module_click docker");
        assert!("module_click".parse::<Action>().is_err());
        assert!("module_click a b".parse::<Action>().is_err());
    }

    #[test]
    fn layouts_are_tmuxs_presets_by_name() {
        use crate::layout::Preset;
        assert_eq!(
            a("select_layout main-vertical"),
            Action::SelectLayout(Preset::MainVertical)
        );
        assert_eq!(a("next_layout"), Action::NextLayout);
        assert_eq!(a("load_layout"), Action::LoadLayout(None));
        assert_eq!(a("restore"), Action::Restore { run: false });
        assert_eq!(a("restore run"), Action::Restore { run: true });
        assert!("restore now".parse::<Action>().is_err());
        assert_eq!(a("save_layout dev"), Action::SaveLayout(Some("dev".into())));
        assert_eq!(a("export_settings"), Action::ExportSettings(None));
        assert_eq!(
            a("export_settings merge"),
            Action::ExportSettings(Some(crate::export::Mode::Merge))
        );
        for bad in ["export_settings toml", "export_settings files merge"] {
            let e = bad.parse::<Action>().unwrap_err().to_string();
            assert!(e.contains("files or merge"), "{e}");
        }
        assert!(matches!(
            "load_layout a/b".parse::<Action>(),
            Err(ActionError::BadArg { .. })
        ));
        assert!(matches!(
            "save_layout two words".parse::<Action>(),
            Err(ActionError::BadArg { .. })
        ));
        assert!(matches!(
            "select_layout".parse::<Action>(),
            Err(ActionError::MissingArg { .. })
        ));
        assert!(matches!(
            "select_layout main".parse::<Action>(),
            Err(ActionError::BadArg { .. })
        ));
        for p in Preset::ALL {
            let act = Action::SelectLayout(p);
            assert_eq!(a(&act.to_string()), act);
        }
    }

    #[test]
    fn rejects_bad_actions_with_the_reason() {
        assert_eq!(
            "fcous left".parse::<Action>(),
            Err(ActionError::Unknown("fcous".into()))
        );
        assert!(matches!(
            "focus".parse::<Action>(),
            Err(ActionError::MissingArg { .. })
        ));
        assert!(matches!(
            "focus sideways".parse::<Action>(),
            Err(ActionError::BadArg { .. })
        ));
        assert!(matches!(
            "workspace 0".parse::<Action>(),
            Err(ActionError::BadArg { .. })
        ));
        assert!(matches!(
            "resize left 0".parse::<Action>(),
            Err(ActionError::BadArg { .. })
        ));
        assert!(matches!(
            "new_pane now".parse::<Action>(),
            Err(ActionError::BadArg { .. })
        ));
        assert_eq!(
            "close_pane now".parse::<Action>(),
            Err(ActionError::UnexpectedArg("close_pane".into()))
        );
        assert!(matches!(
            "exec".parse::<Action>(),
            Err(ActionError::MissingArg { .. })
        ));
        assert_eq!(
            a("float_size 60%"),
            Action::FloatSize(60, 60),
            "one number is both sides"
        );
        for bad in [
            "float_size 5",
            "float_size 60 101",
            "float_size 50 50 50",
            "snap middle",
            "snap left right",
        ] {
            assert!(
                matches!(bad.parse::<Action>(), Err(ActionError::BadArg { .. })),
                "{bad}"
            );
        }
        assert!(matches!(
            "session_accent pink".parse::<Action>(),
            Err(ActionError::BadArg { .. })
        ));
        assert!(matches!(
            "attach".parse::<Action>(),
            Err(ActionError::MissingArg { .. })
        ));
        assert!(matches!(
            "attach 1 2".parse::<Action>(),
            Err(ActionError::BadArg { .. })
        ));
    }

    #[test]
    fn display_round_trips() {
        for s in [
            "new_pane",
            "new_pane down",
            "focus down",
            "resize left 3",
            "workspace empty",
            "move_to_workspace 10",
            "exec htop",
            "help",
            "equalize",
            "sync_toggle",
            "sync_clear",
            "swap_master",
            "float_size 60 40",
            "snap top_right",
            "snap center",
            "command_palette",
            "settings",
            "export_settings",
            "export_settings files",
            "export_settings merge",
            "copy_mode",
            "hints",
            "search",
            "new_session",
            "new_session work",
            "session next",
            "session kumiko",
            "move_workspace_to_session",
            "move_workspace_to_session prev",
            "move_workspace_to_session ai-projects",
            "rename_session",
            "session_accent #ff6a6a",
            "session_accent bright-red",
            "session_accent none",
            "rename_workspace web",
            "unname_workspace",
            "unname_workspace 3",
            "workspace_layout",
            "workspace_layout scrolling",
            "workspace_layout default",
            "rename_pane",
            "quit",
            "quit now",
            "server_switcher",
            "attach 2",
        ] {
            assert_eq!(a(&a(s).to_string()), a(s), "{s}");
        }
    }

    #[test]
    fn the_catalogue_is_every_action() {
        for (name, hint) in CATALOGUE {
            match name.parse::<Action>() {
                Ok(a) => {
                    assert!(
                        !needs_arg(hint),
                        "{name} parses bare but says it needs {hint}"
                    );
                    assert_eq!(a.to_string().split(' ').next(), Some(*name));
                }
                Err(ActionError::MissingArg { .. }) => assert!(needs_arg(hint), "{name}"),
                Err(e) => panic!("{name}: {e}"),
            }
        }
        // And the other way: every action the default config binds is listed.
        let cfg = crate::config::load_from(None, None, None).unwrap();
        for bind in cfg.binds.values().chain(cfg.global_binds.values()) {
            if let crate::config::BindAction::Builtin(a) = &bind.action {
                let s = a.to_string();
                let name = s.split(' ').next().unwrap();
                assert!(CATALOGUE.iter().any(|(n, _)| *n == name), "{name}");
            }
        }
    }
}
