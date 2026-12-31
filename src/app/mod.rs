//! The window manager: state, input routing, actions, and the event loop.
//!
//! One thread owns all of this. PTY threads, the input thread, exec modules and
//! the config watcher only send it messages, so nothing here is shared and
//! nothing needs a lock except each pane's `Term`, which alacritty_terminal's own
//! thread also writes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use alacritty_terminal::event::Event as TermEvent;
use alacritty_terminal::vte::ansi::CursorShape;
use anyhow::Result;
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{Event, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use mlua::{Function, Lua, Table, Value};

use crate::action::{Action, Dir, WorkspaceTarget};
use crate::bar::{self, Click, Piece, Segment, Style};
use crate::config::{self, BindAction, Config, Event as HookEvent, Layout, ModuleKind};
use crate::input;
use crate::layout::{self, PaneId, Placement, Preset, Rect, Split, TabBar};
use crate::pane::{AppEvent, Pane, Size, SpawnOptions};
use crate::render::CursorState;
use crate::theme::BarPosition;
use crate::workspace::Workspace;

mod buffers;
mod closed;
mod copy;
mod display;
mod drag;
mod export;
mod hints;
mod inner_toasts;
mod layouts;
mod loops;
mod nested;
mod open_here;
pub use nested::NestLabel;
mod paste;
mod pickerspec;
mod placements;
mod query;
mod rail;
mod rules;
mod run;
mod screen;
mod scroll;
pub use scroll::{Edge, Peek};
mod session;
mod settings;
mod sidebar;
mod slotsel;
mod snapshots;
mod switch;
#[cfg(test)]
mod testing;
mod themes;
mod titlepieces;
mod touch;
mod transfer;
mod updating;
mod watch;
mod workspaces;

pub use touch::{ButtonState, SheetLayout};
pub(crate) mod upgrade;

pub use buffers::MAX_KEPT as BUFFERS_MAX;

/// Paste buffers kept unless `buffers_kept` says.
pub const fn buffers_kept_default() -> usize {
    buffers::KEPT
}
pub use copy::CopyState;
pub use display::PaneNumbers;
pub use drag::drop_half;
pub use hints::HintState;
pub use run::{run, run_server, run_server_resume};
use session::Session;
pub use switch::PickerLayout;
pub use upgrade::check_handover;

/// The frame cap. Output arriving faster than this is coalesced: the pane is drawn
/// at its latest state once per interval, not once per read.
const FRAME: Duration = Duration::from_micros(8_333);
/// Editors save in several steps (write, rename, chmod); one reload for all of them.
const RELOAD_DEBOUNCE: Duration = Duration::from_millis(150);
/// The longest `ranma.hold_reload` holds before ranma lets go of it.
const RELOAD_HOLD_MAX: Duration = Duration::from_secs(10 * 60);
/// How often, at most, the workspaces module reads which program each pane runs.
const PROGRAMS_EVERY: Duration = Duration::from_millis(500);
/// How long a bar message stays. It was until the next key in WM mode, so an
/// error said once sat in the bar for as long as you typed into programs.
const STATUS_FOR: Duration = Duration::from_secs(5);
/// Hooks that run actions that fire hooks: stop before it becomes a loop.
const MAX_LUA_DEPTH: u8 = 4;
/// How often a pane printing out of sight is asked for its next wakeup
/// while a `pane_idle` hook waits on it.
const IDLE_REARM: Duration = Duration::from_secs(1);
/// How long the pointer rests on a cell before `hover` fires.
const HOVER_REST: Duration = Duration::from_millis(150);
/// The workspace number the scratchpad reports in hook payloads and state.
const SCRATCHPAD: u8 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Keys go to the focused pane; only the leader is looked at.
    #[default]
    Normal,
    /// Keys are looked up in the bind table.
    Wm,
    /// Keys move a cursor through the focused pane's scrollback (see `copy`).
    Copy,
}

/// Where one pane is drawn this frame.
#[derive(Debug, Clone, Copy)]
pub struct PaneView {
    pub id: PaneId,
    /// Including the border.
    pub outer: Rect,
    /// The pane's own cells: its PTY size.
    pub inner: Rect,
    pub focused: bool,
    pub floating: bool,
    /// Blank cells between its edges and its text (`panes.padding`),
    /// `[top, right, bottom, left]`: `inner` is inside them.
    pub pad: [u16; 4],
}

/// What on the bar the pointer is over (card c446).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BarHover {
    Workspace(u8),
    Module(String),
}

/// The title row draws the groups' tabs: each group's tab row goes back to
/// its panes, the one shown and the hidden ones alike, so they keep one size.
/// A row that is not a group's (monocle's strip of panes, in a row of the
/// chrome's own) has no pane right under it, and stays.
fn give_back_tab_rows(f: &mut Frame, sides: [u16; 4]) {
    let mut kept = Vec::new();
    for tb in std::mem::take(&mut f.tab_bars) {
        let h = tb.rect.h;
        let under = |r: Rect| r.y == tb.rect.y + h && r.x == tb.rect.x && r.w == tb.rect.w;
        if !f.views.iter().any(|v| under(v.outer)) {
            kept.push(tb);
            continue;
        }
        for v in f.views.iter_mut().filter(|v| under(v.outer)) {
            v.outer = Rect::new(v.outer.x, tb.rect.y, v.outer.w, v.outer.h + h);
            v.inner = v.outer.inset_sides(sides);
        }
        for (id, r) in f.hidden.iter_mut() {
            if tb.tabs.contains(id) && r.y >= tb.rect.y + h {
                *r = Rect::new(r.x, r.y - h, r.w, r.h + h);
            }
        }
    }
    f.tab_bars = kept;
}

impl PaneView {
    /// Inside its edges: its text and the padding round it.
    pub fn body(&self) -> Rect {
        let [t, r, b, l] = self.pad;
        let i = self.inner;
        Rect::new(
            i.x.saturating_sub(l),
            i.y.saturating_sub(t),
            i.w + l + r,
            i.h + t + b,
        )
    }
}

/// Which sides of a pane have a border drawn on them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drawn {
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
    pub left: bool,
}

impl PaneView {
    /// The sides its border is drawn on: wherever the inner area stands in
    /// from the outer one (`border.edges`; none for a frameless pane).
    pub fn drawn(&self) -> Drawn {
        let (o, i) = (self.outer, self.body());
        Drawn {
            top: i.y > o.y,
            right: i.right() < o.right(),
            bottom: i.bottom() < o.bottom(),
            left: i.x > o.x,
        }
    }
}

/// Everything a frame needs to know about where things go.
#[derive(Debug, Default)]
pub struct Frame {
    /// In drawing order: tiles, then floats bottom to top, then the scratchpad.
    pub views: Vec<PaneView>,
    /// Panes not shown (background tabs, a fullscreen workspace's others) with the
    /// inner size they would have, so showing them does not resize the program.
    pub hidden: Vec<(PaneId, Rect)>,
    pub tab_bars: Vec<TabBar>,
    /// Where the scratchpad is drawn, when it is shown.
    pub overlay: Option<Rect>,
    /// In a strip: columns across the screen's edge, drawn cut and dimmed.
    pub peeks: Vec<Peek>,
    /// In a strip: the screen's edges with more of the strip beyond them.
    pub edges: Vec<Edge>,
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    Move {
        id: PaneId,
        dx: u16,
        dy: u16,
    },
    Resize {
        id: PaneId,
        start: Rect,
        /// The edges the drag moves; the others stay put.
        grip: drag::Grip,
        x: u16,
        y: u16,
    },
    /// A tile border between two panes; `last` is the pointer's position along
    /// the axis at the previous event.
    Edge {
        id: PaneId,
        split: Split,
        last: u16,
    },
    /// A tile picked up by its title bar, to drop beside another.
    Tile {
        id: PaneId,
    },
    /// Selecting text in a pane with the mouse (see `drag`, "Selecting").
    Select {
        id: PaneId,
        /// The grid cell the press landed on, always part of the selection.
        anchor: alacritty_terminal::index::Point,
    },
}

/// The parts of state hooks and state-driven modules react to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Observed {
    session: String,
    /// Whether this ranma is engaged (see `engaged`); announced to a ranma around it.
    engaged: bool,
    focus: Option<PaneId>,
    /// A ranma under the shown scratchpad that keeps its focus (see `held_focus`).
    held: Option<PaneId>,
    workspace: u8,
    mode: Mode,
    user_mode: Option<String>,
    title: String,
    /// The host a ranma in the focused pane names: it goes into our own title.
    inner_host: Option<String>,
    panes: usize,
}

/// The one clone of hako a server makes (`App::start_hako`).
#[derive(Debug)]
enum HakoClone {
    Running {
        id: u64,
        tmp: std::path::PathBuf,
        dest: std::path::PathBuf,
    },
    Done,
    Failed,
}

/// A test's stand-in for loading the config directory, given the profile.
#[cfg(test)]
type TestLoader = Box<dyn Fn(Option<&str>) -> anyhow::Result<Config>>;

pub struct App {
    pub config: Config,
    pub panes: HashMap<PaneId, Pane>,
    /// The shown session's workspaces (see `session` for how sessions swap).
    workspaces: BTreeMap<u8, Workspace>,
    current: u8,
    sessions: Vec<Session>,
    active_session: usize,
    /// What the theme's random background picks draw from: drawn once at
    /// start and again by `background_shuffle`, kept across reloads, so a
    /// settings edit does not change the picture.
    pub(crate) background_seed: u64,
    scratch: Workspace,
    scratch_shown: bool,
    pub mode: Mode,
    /// A one-line message for the bar; cleared by the next key in WM mode, or
    /// after `STATUS_FOR`.
    pub status: Option<String>,
    /// The bar message an error put there, while it is the one shown: a
    /// click on it opens the log, where it is in full (`journal`).
    error_status: Option<String>,
    /// Times `open_logs` was asked for, in tests, which never open the
    /// user's real log.
    #[cfg(test)]
    logs_opened: usize,
    /// The texts `show_closed` would have opened, in tests.
    #[cfg(test)]
    closed_shown: Vec<std::path::PathBuf>,
    /// The message `run_timers` last saw and when: a new one starts the
    /// clock, wherever it was set from.
    status_seen: Option<(String, Instant)>,
    screen: Rect,
    next_id: PaneId,
    tx: Sender<AppEvent>,
    dirty: bool,
    quit: bool,
    visible: HashSet<PaneId>,
    drag: Option<Drag>,
    /// What the last completed event left behind, for change detection.
    observed: Observed,
    lua_depth: u8,
    /// The Lua of configurations a reload replaced while a call was still
    /// out: what that call returned lives in it, and reading it with its Lua
    /// gone is a panic. Let go at the next outermost call.
    retired_lua: Vec<Lua>,
    /// A `copy` hook is running: its own copies do not fire it again.
    in_copy_hook: bool,
    /// The bar modules on screen at the last look (`module_shown`).
    modules_shown: std::collections::BTreeSet<String>,

    /// Lua and exec module output, keyed by module name.
    module_values: HashMap<String, Segment>,
    module_due: HashMap<String, Instant>,
    /// Title pieces' last results, by piece and pane (`ranma.title_piece`).
    piece_values: HashMap<(String, PaneId), Segment>,
    /// When each timed title piece runs next.
    piece_due: HashMap<String, Instant>,
    /// The title piece with a `hover_style` under the pointer: its pane and
    /// its place in the row.
    piece_hover: Option<(PaneId, usize)>,
    /// The panes' states the pieces were last run on (urgent, synced,
    /// zoomed): a change runs them again.
    piece_states: u64,
    /// What on the bar is under the pointer, when it looks different there.
    bar_hover: Option<BarHover>,
    /// A bar on the left or right: open over the panes, and its tooltip.
    side: rail::SideState,
    /// Modules' rows on a rail, as they last ran.
    rail_values: HashMap<String, rail::RailValue>,
    /// What to call back when the picker or prompt a plugin opened closes.
    lua_ui: Option<crate::luaui::Hooks>,
    /// Panes that printed since they were last idle: when the burst began and
    /// when they last printed. Kept only while a `pane_idle` hook exists.
    activity: HashMap<PaneId, (Instant, Instant)>,
    /// When to look for panes gone quiet.
    idle_due: Option<Instant>,
    /// Panes watched by `monitor_silence`: how long a quiet counts, and when
    /// they last printed (none once they have been reported quiet).
    silence: HashMap<PaneId, (Duration, Option<Instant>)>,
    /// When to look at them again.
    silence_due: Option<Instant>,
    /// The directory each pane's shell was last seen in, for `cwd_change`.
    cwds: HashMap<PaneId, String>,
    /// Panes on the alternate screen when `screen_change` last looked.
    alt_screens: HashSet<PaneId>,
    /// The cell the pointer is over (pane, line, column, x, y), and when it
    /// has rested there long enough for `hover`.
    hover_at: Option<(PaneId, i32, u16, u16, u16)>,
    hover_due: Option<Instant>,
    hover_sent: Option<(PaneId, i32, u16, u16, u16)>,
    module_running: HashSet<String>,
    /// Bumped on config reload so results of the old config's execs are dropped.
    module_generation: u64,
    reload_at: Option<Instant>,
    /// Plugins holding back the reloads a file change sets off
    /// (`ranma.hold_reload`), by name, and since when.
    pub(super) reload_holds: std::collections::HashMap<String, Instant>,
    /// A reload came while held: it goes when the last hold is released.
    pub(super) reload_waiting: bool,
    /// What a reload loads, in place of the config directory: a test's
    /// config, so a reload under test never reads the user's files.
    #[cfg(test)]
    reload_with: Option<TestLoader>,

    picker: Option<crate::picker::Picker>,
    /// The settings panel, while open (`settings`).
    settings: Option<settings::SettingsState>,
    /// Plugins' badges on panes' borders, by pane: (owner, badge).
    badges: HashMap<PaneId, Vec<(String, crate::screen::Badge)>>,
    /// Badge owners in the order first seen: badges keep their places as
    /// their states change.
    badge_owners: Vec<String>,
    /// A plugin's tooltip, and its pane's scroll when it was set: it goes
    /// once the pane scrolls.
    pub tooltip: Option<(crate::luaui::TooltipSpec, usize)>,
    /// The config directory's watcher, made again on every reload so that a
    /// directory linked in since (a plugin's) is followed too.
    pub(super) watcher: Option<notify::RecommendedWatcher>,
    /// The clone fetching hako on a first start, or that it failed: one try
    /// per server, so an offline box is told once, not on every reload.
    hako_clone: Option<HakoClone>,
    /// Plugins' `pane:watch`es, by id; the panes that printed since the last
    /// look, and when the next look is due.
    watches: std::collections::BTreeMap<u64, watch::Watch>,
    watch_pending: HashSet<PaneId>,
    watch_due: Option<Instant>,
    /// A plugin's screen, in the same slot (`ranma.screen`).
    plugin_screen: Option<screen::PluginScreen>,
    /// The screen `o` left for its options, back on `esc`.
    stashed_screen: Option<screen::PluginScreen>,
    /// A screen waiting for settings to answer about unsaved edits.
    pending_screen: Option<Box<crate::luascreen::ScreenSpec>>,
    /// An `export_settings` waiting on one of its questions.
    export: Option<export::PendingExport>,
    /// Whether the slot (settings or a plugin's screen) has the keyboard,
    /// or has handed it to the panes behind it while staying open.
    slot_keys: bool,
    /// When a plugin's screen was last drawn, and when it is next due.
    screen_drawn: Option<Instant>,
    screen_redraw_due: Option<Instant>,
    copy: Option<CopyState>,
    /// Bytes for the host terminal itself (OSC 52 clipboard writes), written by
    /// the event loop after the event that queued them.
    host_out: Vec<Vec<u8>>,
    /// Under WSL, the thread setting Windows' clipboard, started by the first
    /// copy that goes there (`winclip`).
    win_clip: Option<crate::winclip::Writer>,
    /// Outside WSL, the thread setting this machine's clipboard (`sysclip`),
    /// started by the first copy that goes there; `Some(None)` once no tool
    /// was found, so the PATH is searched once.
    sys_clip: Option<Option<crate::winclip::Writer>>,
    /// (pane, rule index) pairs already applied, so title rules fire once.
    rules_applied: HashSet<(PaneId, usize)>,
    /// The named group a rule put each pane in (`group = "servers"`).
    pane_groups: HashMap<PaneId, String>,
    /// Each pane's own looks: what rules and `pane:style` set, merged, and
    /// parsed (DESIGN.md, "Looks a single pane may override").
    pub(super) pane_looks: HashMap<PaneId, (toml::Table, crate::theme::PaneLooks)>,
    /// The last pane that had focus anywhere. A new session or an empty
    /// scratchpad has no focused pane of its own, and still starts where you were.
    last_focused: Option<PaneId>,
    /// The shown session's workspace before this one: `workspace last`.
    last_workspace: Option<u8>,
    /// The host terminal's colours, asked once at startup (see `hostcolors`).
    pub host_colors: crate::hostcolors::HostColors,
    pub toasts: crate::toast::Toasts,
    /// Where a tile being dragged would land (see `drag`).
    drop_preview: Option<(PaneId, Dir)>,
    /// The source has commits this binary lacks (see `update`).
    update_available: Option<crate::update::Behind>,
    /// A `leader U` running in the background (see `updating`).
    update_job: Option<updating::UpdateJob>,
    /// The failed update's toast and its log, opened by a click on it.
    update_log: Option<(u64, std::path::PathBuf)>,
    /// A Lua toast's `on_click`, by toast id; only toasts still shown.
    toast_clicks: HashMap<u64, std::rc::Rc<mlua::RegistryKey>>,
    /// This server's name (`None` standalone), for what it leaves on disk.
    pub server_name: Option<String>,
    /// The theme to put back if the theme picker closes without a choice.
    theme_preview: Option<themes::Preview>,
    /// The toast saying which roles the theme in use lacks, to take down
    /// when the next load or profile switch says it again or not at all.
    role_toast: Option<u64>,
    /// The last left press a mouse bind saw, for a double click.
    bind_click: Option<(Instant, u16, u16)>,
    /// What each workspace's placement policy last arranged, and the state
    /// table it keeps between calls (see `placements`).
    placement_shapes: HashMap<u8, placements::Shape>,
    placement_state: HashMap<u8, std::rc::Rc<mlua::RegistryKey>>,
    /// The pane holding a mouse selection, cleared by the next click or key.
    selection_pane: Option<PaneId>,
    /// A mouse selection in the slot (see `slotsel`).
    slot_sel: Option<slotsel::SlotSelection>,
    /// The last left click, for double and triple clicks: when, where, how many.
    last_click: Option<(Instant, u16, u16, u8)>,
    /// The pane a mouse press went to: its drags and its release follow it there,
    /// and nowhere else gets them (see `handle_mouse_normal`).
    mouse_capture: Option<PaneId>,
    /// What a latch added to the press in a pane's text that is still held
    /// down: its drags and its release carry the same modifiers (see
    /// `latched_press`).
    press_latched: crossterm::event::KeyModifiers,
    /// The title last given to the host terminal (see `announce`).
    host_title: String,
    /// The detach action ran; the event loop sends the client away.
    detach_requested: bool,
    /// `attach NAME` ran; the event loop passes the client on to that server.
    switch_requested: Option<String>,
    /// The socket of the ranma the attached client runs inside (see
    /// `proto::Hello::inside`): the one server it cannot switch to.
    client_inside: Option<String>,
    /// The terminal showing this ranma reached it over SSH (see `title_host`).
    client_remote: bool,
    /// The terminal driving the screen is a phone or a tablet (see
    /// `proto::Hello::mobile`).
    client_mobile: bool,
    /// Modifiers held for the next key (`latch`), and the toolbar face being
    /// pressed (see `touch`).
    latches: touch::Latches,
    pressed: Option<touch::Pressed>,
    /// Mouse reporting is off until then, so a tap opens the phone's keyboard
    /// (the `keyboard` action, see `touch`).
    keyboard_due: Option<Instant>,
    /// The toolbar face whose picker (sheet) is open: tapped again, it closes.
    sheet_from: Option<(String, crate::toolbar::Slot)>,
    /// The program in the foreground of each workspace's focused pane, for the
    /// workspaces module (` 3:nvim `). Read from /proc at most every
    /// `PROGRAMS_EVERY`, and only after something happened, so idle stays idle.
    programs: HashMap<PaneId, String>,
    /// Each shown pane's foreground program and directory, for border titles
    /// whose format names them; read with `programs`, never by a frame.
    pane_facts: HashMap<PaneId, (Option<String>, Option<String>)>,
    programs_read: Option<Instant>,
    programs_due: Option<Instant>,
    /// The cpu module's previous sample: usage is the change since.
    cpu_prev: Option<crate::sysstat::CpuSample>,
    /// `ranma wait` requests, answered when their pane ends (see `query`).
    waiters: HashMap<PaneId, Vec<query::Reply>>,
    /// Exit statuses of children that ended, until their pane is closed.
    exit_codes: HashMap<PaneId, i32>,
    /// Panes whose program ended and that stayed (`remain_on_exit`), with
    /// its exit status. Enter in one runs it again.
    dead: HashMap<PaneId, Option<i32>>,
    /// Panes that stay when their program ends whatever `remain_on_exit`
    /// says: the palette's shell commands (`:!make`).
    kept: HashSet<PaneId>,
    /// Images programs sent (see `graphics`), and what of them is still to
    /// go to the terminals that can show them.
    pub(crate) graphics: crate::graphics::Graphics,
    pub(crate) graphics_out: Vec<Vec<u8>>,
    /// A terminal showing this server can show images (it answered the
    /// graphics query at its start): set by the event loop.
    pub(crate) host_graphics: bool,
    /// Panes whose output `pipe_pane` sends somewhere, and where.
    pipes: HashMap<PaneId, crate::pipe::Sink>,
    /// What was copied lately, newest first (see `buffers`).
    buffers: Vec<String>,
    /// Panes whose program ended and will stay, until the event loop has
    /// read the last of their output.
    exited: HashMap<PaneId, std::process::ExitStatus>,
    /// The last panes to end and their exit statuses, for a late `wait`.
    ended: std::collections::VecDeque<(PaneId, Option<i32>)>,
    /// Popups: when the key pane closes, the value pane gets focus back.
    return_focus: HashMap<PaneId, PaneId>,
    /// Panes marked for synchronized input (see `typed`).
    synced: HashSet<PaneId>,
    /// Panes that rang the bell, or went quiet under `monitor_silence`,
    /// while not focused: urgent until focused (`pane.urgent`, the state
    /// colours).
    urgent_panes: HashSet<PaneId>,
    /// Labelled links over the focused pane, waiting for a label (see `hints`).
    hints: Option<HintState>,
    /// The `ranma.mode` WM mode is in, if one is: its keys are looked up.
    user_mode: Option<String>,
    /// Numbers over the panes, waiting for one to be typed (see `display`).
    numbers: Option<PaneNumbers>,
    /// Where a right-click menu was opened: it is drawn there.
    menu_at: Option<(u16, u16)>,
    /// When the which-key hint shows, if WM mode is still waiting then.
    hint_due: Option<Instant>,
    /// A paste waiting on its upload (see `paste`).
    /// Pastes waiting on their uploads, at most one per pane (see `paste`).
    pending_pastes: Vec<paste::PendingPaste>,
    paste_seq: u64,
    /// A file `ranma.open_here` or `ranma.download_here` is fetching (see
    /// `open_here`).
    pending_open: Option<open_here::PendingOpen>,
    open_seq: u64,
    /// When the bars of the transfers running move next (see `transfer`).
    transfer_due: Option<Instant>,
    /// The pane a key or a click was last passed to a ranma in, and when: a
    /// ranma there asking for `paste_image`, `open_here` or `download_here`
    /// is only heard just after (see `paste`, `open_here`).
    passed_key: Option<(PaneId, Instant)>,
    /// The which-key hint is up (see `whichkey`).
    hint_on: bool,
    /// The chord that opened WM mode: the hint's title.
    wm_chord: Option<crate::keys::Chord>,
    /// The folders opened in WM mode, by the key each is on: WM mode looks
    /// keys up in the last one's (see `wm_table`).
    folder: Vec<crate::keys::Chord>,
    /// What the ranma in each pane reported (see `nested`).
    reports: HashMap<PaneId, crate::nestbar::Report>,
    /// A ranma around the attached client answered its question: it shows
    /// this ranma's workspaces (see `nested`).
    pub client_outer: bool,
    /// The protocol the ranma around this one answered in (0 with none).
    outer_v: u32,
    /// The terminal showing this ranma has focus (the last focus event).
    host_focused: bool,
    /// The report last sent outward, so only a change is sent.
    last_report: Option<crate::nestbar::Report>,
    /// The toasts last sent to the ranma around this one (see
    /// `inner_toasts`), so they go again only when they change.
    last_toasts_sent: Option<Vec<crate::nestbar::WireToast>>,
    /// The toasts each pane's ranma sent, each with this ranma's copy.
    inner_toasts: HashMap<PaneId, Vec<(crate::nestbar::WireToast, u64)>>,
    /// The marks of the terminals each pane's ranma is shown on and shows
    /// (see `loops`), and those a standalone ranma last passed on.
    inner_terminals: HashMap<PaneId, Vec<String>>,
    terminals_sent: Vec<String>,
    /// The pane whose loop was answered with "disconnect the far side"; the
    /// event loop, which has the terminals, does it.
    loop_cut: Option<PaneId>,
    /// The secret an outer ranma's click carries (`nestbar::click_paste`):
    /// only the ranma this one reports to has it, so a paste cannot fake one.
    click_token: String,
    /// `toolbar_target here`: toolbar buttons act on this ranma even while
    /// the focused pane holds another. Off, they follow the focus into it.
    toolbar_here: bool,
    /// The colours the ranma around the attached client sent (see `nested`).
    outer_colors: Option<serde_json::Map<String, serde_json::Value>>,
    /// The colours the ranma in the focused pane reported, while
    /// `theme_colors = "inner"` draws with them (see `nested`).
    inner_colors: Option<serde_json::Map<String, serde_json::Value>>,
    /// The theme's own colours while another ranma's are drawn instead.
    own_colors: Option<crate::theme::Colors>,
    /// This ranma's own bar while an inner one's is drawn, and that one
    /// (`follow_inner_bar`, card c464).
    own_bar: Option<nested::OwnBar>,
    inner_bar: Option<crate::nestbar::WireBar>,
    /// The pane drawn without a border last time (see `frameless`).
    frameless_was: Option<PaneId>,
    /// Where `save_layout` writes and `load_layout` reads (see `layouts`).
    layouts_dir: Option<std::path::PathBuf>,
    /// Where panes closed by hand are remembered (`closed`); `None` in
    /// tests unless one sets it, so they never write the user's.
    closed_dir: Option<std::path::PathBuf>,
    /// The config directory the keyboard reads and writes: the themes the
    /// picker and the settings panel list, and the `settings.toml` they and
    /// `export_settings` write. `config::config_dir()` at start; tests point
    /// it at a directory of their own, or `None`, so they never touch the
    /// user's (card c488).
    config_dir: Option<std::path::PathBuf>,
    /// This server's snapshot of itself (see `snapshots`); `None` standalone.
    snapshots: Option<snapshots::Snapshots>,
    snapshot_due: Option<Instant>,
    /// The snapshot a fresh server set aside, while its question is open.
    restore_offer: Option<crate::restore::Server>,
    /// When a terminal last typed, pasted or clicked here: a pane ending
    /// soon after is one its user closed (see `snapshots`).
    last_typed: Option<Instant>,
    /// A pane ended with nobody at the keyboard, the way a whole session
    /// ends at a shutdown: the snapshot keeps what it had until someone
    /// types again (see `snapshots`).
    snapshot_held: bool,
    /// The quit under way was asked for (`quit`, `quit now`, `ranma kill`),
    /// not a signal or a shutdown: its snapshot is not offered back.
    quit_forgets: bool,
    /// Panes a restore answering the offer may start again in a place of
    /// the snapshot's: a fresh server's own idle shells (see `snapshots`).
    restore_into: Vec<PaneId>,
}

/// A seed nobody can guess twice in a row: std's per-process hash keys,
/// with the clock mixed in.
fn fresh_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    if let Ok(d) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        h.write_u128(d.as_nanos());
    }
    h.finish()
}

impl App {
    pub fn new(config: Config, tx: Sender<AppEvent>, cols: u16, rows: u16) -> App {
        let mut workspaces = BTreeMap::new();
        workspaces.insert(1, Workspace::default());
        let mut app = App {
            config,
            panes: HashMap::new(),
            workspaces,
            current: 1,
            sessions: vec![Session {
                name: "main".into(),
                workspaces: BTreeMap::new(),
                current: 1,
                accent: None,
                last: None,
            }],
            active_session: 0,
            scratch: Workspace::default(),
            scratch_shown: false,
            mode: Mode::Normal,
            status: None,
            error_status: None,
            #[cfg(test)]
            logs_opened: 0,
            #[cfg(test)]
            closed_shown: Vec::new(),
            status_seen: None,
            screen: Rect::new(0, 0, cols, rows),
            next_id: 1,
            tx,
            dirty: true,
            quit: false,
            visible: HashSet::new(),
            drag: None,
            observed: Observed {
                session: "main".into(),
                workspace: 1,
                ..Default::default()
            },
            lua_depth: 0,
            retired_lua: Vec::new(),
            in_copy_hook: false,
            modules_shown: Default::default(),
            module_values: HashMap::new(),
            module_due: HashMap::new(),
            piece_values: HashMap::new(),
            piece_due: HashMap::new(),
            piece_hover: None,
            piece_states: 0,
            side: Default::default(),
            rail_values: HashMap::new(),
            bar_hover: None,
            lua_ui: None,
            activity: HashMap::new(),
            idle_due: None,
            silence: HashMap::new(),
            silence_due: None,
            cwds: HashMap::new(),
            alt_screens: HashSet::new(),
            hover_at: None,
            hover_due: None,
            hover_sent: None,
            module_running: HashSet::new(),
            module_generation: 0,
            reload_at: None,
            reload_holds: Default::default(),
            background_seed: fresh_seed(),
            reload_waiting: false,
            #[cfg(test)]
            reload_with: None,
            picker: None,
            settings: None,
            plugin_screen: None,
            slot_keys: true,
            watches: std::collections::BTreeMap::new(),
            watch_pending: HashSet::new(),
            watch_due: None,
            watcher: None,
            tooltip: None,
            badges: HashMap::new(),
            badge_owners: Vec::new(),
            stashed_screen: None,
            pending_screen: None,
            export: None,
            screen_drawn: None,
            screen_redraw_due: None,
            copy: None,
            host_out: Vec::new(),
            win_clip: None,
            sys_clip: None,
            rules_applied: HashSet::new(),
            pane_groups: HashMap::new(),
            pane_looks: HashMap::new(),
            last_focused: None,
            last_workspace: None,
            host_colors: Default::default(),
            toasts: Default::default(),
            drop_preview: None,
            update_available: None,
            update_job: None,
            update_log: None,
            toast_clicks: HashMap::new(),
            server_name: None,
            theme_preview: None,
            role_toast: None,
            bind_click: None,
            placement_shapes: HashMap::new(),
            placement_state: HashMap::new(),
            layouts_dir: crate::layouts::dir(),
            closed_dir: if cfg!(test) {
                None
            } else {
                crate::closed::dir()
            },
            config_dir: config::config_dir(),
            snapshots: None,
            snapshot_due: None,
            restore_offer: None,
            last_typed: None,
            snapshot_held: false,
            quit_forgets: false,
            restore_into: Vec::new(),
            selection_pane: None,
            slot_sel: None,
            last_click: None,
            mouse_capture: None,
            press_latched: crossterm::event::KeyModifiers::NONE,
            host_title: String::new(),
            detach_requested: false,
            switch_requested: None,
            client_inside: None,
            client_remote: false,
            client_mobile: false,
            latches: Default::default(),
            pressed: None,
            keyboard_due: None,
            sheet_from: None,
            programs: HashMap::new(),
            pane_facts: HashMap::new(),
            programs_read: None,
            programs_due: None,
            cpu_prev: None,
            waiters: HashMap::new(),
            exit_codes: HashMap::new(),
            dead: HashMap::new(),
            kept: HashSet::new(),
            buffers: Vec::new(),
            pipes: HashMap::new(),
            graphics: Default::default(),
            graphics_out: Vec::new(),
            host_graphics: false,
            exited: HashMap::new(),
            ended: Default::default(),
            return_focus: HashMap::new(),
            synced: HashSet::new(),
            urgent_panes: HashSet::new(),
            hints: None,
            numbers: None,
            user_mode: None,
            menu_at: None,
            hint_due: None,
            pending_pastes: Vec::new(),
            paste_seq: 0,
            pending_open: None,
            transfer_due: None,
            open_seq: 0,
            passed_key: None,
            hint_on: false,
            wm_chord: None,
            folder: Vec::new(),
            reports: HashMap::new(),
            client_outer: false,
            outer_v: 0,
            host_focused: true,
            last_report: None,
            last_toasts_sent: None,
            inner_toasts: HashMap::new(),
            inner_terminals: HashMap::new(),
            terminals_sent: Vec::new(),
            loop_cut: None,
            click_token: crate::nestbar::new_click_token(),
            toolbar_here: false,
            outer_colors: None,
            inner_colors: None,
            own_colors: None,
            own_bar: None,
            inner_bar: None,
            frameless_was: None,
            hako_clone: None,
        };
        app.schedule_modules(Instant::now());
        app.report_plugin_failures();
        app.start_hako();
        app
    }

    /// A first start without hako: clone it (DESIGN.md, "hako ships with
    /// ranma"), and reload when it is there. Nothing to do when it is loaded,
    /// off, or a clone already ran this server.
    fn start_hako(&mut self) {
        let crate::hako::State::Missing(dest) = &self.config.hako else {
            return;
        };
        if self.hako_clone.is_some() {
            return;
        }
        let dest = dest.clone();
        crate::hako::sweep_parts(&dest);
        let tmp = crate::hako::tmp_dir(&dest);
        let id = crate::jobs::next_id();
        self.toast(
            "installing hako, the plugin manager (git clone)",
            crate::toast::Level::Normal,
            None,
        );
        self.hako_clone = Some(HakoClone::Running {
            id,
            tmp: tmp.clone(),
            dest,
        });
        crate::jobs::start(id, crate::hako::clone_spec(&tmp), self.tx.clone());
    }

    /// hako's clone ended: put it in place and reload, or say why not.
    fn hako_cloned(&mut self, exit: &crate::jobs::Exit) {
        let Some(HakoClone::Running { tmp, dest, .. }) = self.hako_clone.take() else {
            return;
        };
        match crate::hako::finish(&tmp, &dest, exit) {
            Ok(()) => {
                self.hako_clone = Some(HakoClone::Done);
                self.toast(
                    "hako installed; reloading the config",
                    crate::toast::Level::Normal,
                    None,
                );
                self.reload_config();
            }
            Err(why) => {
                self.hako_clone = Some(HakoClone::Failed);
                self.toast(
                    format!("hako: could not install the plugin manager: {why}"),
                    crate::toast::Level::Urgent,
                    None,
                );
            }
        }
        self.dirty = true;
    }

    /// A plugin that failed to load was dropped and the rest run without it;
    /// say which, and why, so the drop is never silent. Longer than a usual
    /// toast: it may land while nobody is looking yet.
    fn report_plugin_failures(&mut self) {
        // Running on the built-in defaults because init.lua did not load:
        // said until it does (a reload that works dismisses it).
        if let Some(e) = self.config.load_error.clone() {
            crate::journal::error(format!(
                "config error at start, on the built-in defaults: {e}"
            ));
            self.toast(
                format!(
                    "config error, running on the built-in defaults until init.lua loads: {}",
                    e.lines().next().unwrap_or("")
                ),
                crate::toast::Level::Urgent,
                Some(Duration::from_secs(3600)),
            );
        } else {
            self.toasts
                .dismiss_text_prefix("config error, running on the built-in defaults");
        }
        let failed: Vec<(String, String)> = self
            .config
            .plugins
            .iter()
            .filter_map(|p| {
                let name = p.path.file_name()?.to_string_lossy().into_owned();
                Some((name, p.error.as_ref()?.lines().next()?.to_string()))
            })
            .collect();
        for p in &self.config.plugins {
            if let Some(e) = &p.error {
                crate::journal::error(format!("plugin {} not loaded: {e}", p.path.display()));
            }
        }
        for (name, why) in failed {
            self.toast(
                format!("plugin {name} not loaded: {why}"),
                crate::toast::Level::Urgent,
                Some(Duration::from_secs(15)),
            );
        }
        for w in self.config.warnings.clone() {
            crate::journal::warn(&w);
            self.toast(
                w,
                crate::toast::Level::Normal,
                Some(Duration::from_secs(15)),
            );
        }
        self.report_missing_roles();
    }

    /// The roles the bar and title row name that the theme in use lacks,
    /// drawn as normal: one warning, in the journal and a toast, each time
    /// the configuration or the profile in use changes (DESIGN.md, "A role
    /// the theme lacks is drawn as normal").
    fn report_missing_roles(&mut self) {
        crate::bar::forget_missing_styles();
        // The last one said is about a theme or a profile no longer in use.
        if let Some(id) = self.role_toast.take() {
            self.toasts.dismiss(id);
        }
        if let Some(w) = self.config.role_warning() {
            // What to do goes with what is wrong: a role is a table in the
            // theme, which the warning alone never said.
            let fix = self.config.role_fix(self.config_dir.as_deref());
            match &fix {
                Some(f) => crate::journal::warn(format!("{w}. Fix: {f}")),
                None => crate::journal::warn(&w),
            }
            self.role_toast = self.toasts.push_rich(
                w,
                None,
                fix,
                crate::toast::Level::Normal,
                Duration::from_secs(20),
                Instant::now(),
            );
            self.dirty = true;
        }
    }

    // ---- where things are ------------------------------------------------------

    /// The layout a workspace is laid out in: a profile's that names one,
    /// else its own (`workspace_layout`), else the `layout` setting.
    pub fn layout_of(&self, ws: &Workspace) -> Layout {
        self.config.layout_for(ws.layout)
    }

    /// The layout of the workspace shown. The scratchpad floats everything,
    /// so while it is shown this is the setting, and nothing reads it.
    pub fn layout_here(&self) -> Layout {
        self.layout_of(self.active())
    }

    /// The workspace keys and actions apply to: the scratchpad while it is shown.
    fn active(&self) -> &Workspace {
        if self.scratch_shown {
            &self.scratch
        } else {
            self.workspaces
                .get(&self.current)
                .expect("current workspace exists")
        }
    }

    fn active_mut(&mut self) -> &mut Workspace {
        if self.scratch_shown {
            &mut self.scratch
        } else {
            self.workspaces
                .get_mut(&self.current)
                .expect("current workspace exists")
        }
    }

    /// A pane's badges, in the order their owners first set one.
    pub fn badges_of(&self, id: PaneId) -> Vec<crate::screen::Badge> {
        self.badges_of_where(id, |_| true)
    }

    /// A pane's badges whose owner passes `keep`, in the owners' order.
    pub fn badges_of_where(
        &self,
        id: PaneId,
        keep: impl Fn(&str) -> bool,
    ) -> Vec<crate::screen::Badge> {
        let Some(list) = self.badges.get(&id) else {
            return Vec::new();
        };
        let mut out: Vec<&(String, crate::screen::Badge)> =
            list.iter().filter(|(o, _)| keep(o)).collect();
        out.sort_by_key(|(o, _)| self.badge_owners.iter().position(|x| x == o));
        out.into_iter().map(|(_, b)| b.clone()).collect()
    }

    pub fn focused(&self) -> Option<PaneId> {
        self.active().focused
    }

    /// The workspace holding a pane, and its number (the scratchpad's is 0).
    fn locate(&self, id: PaneId) -> Option<u8> {
        if self.scratch.contains(id) {
            return Some(SCRATCHPAD);
        }
        self.workspaces
            .iter()
            .find(|(_, ws)| ws.contains(id))
            .map(|(n, _)| *n)
    }

    fn ws_mut(&mut self, n: u8) -> &mut Workspace {
        if n == SCRATCHPAD {
            &mut self.scratch
        } else {
            self.workspaces.entry(n).or_default()
        }
    }

    pub fn current_workspace(&self) -> u8 {
        self.current
    }

    /// The background art the shown workspace has, if any
    /// (`[background]`, `Arts::for_workspace`).
    pub fn background(&self) -> Option<&crate::art::Art> {
        self.config
            .theme
            .arts
            .for_workspace(self.current, self.background_seed)
            .map(|a| &**a)
    }

    pub fn scratch_state(&self) -> (bool, bool) {
        (!self.scratch.is_empty(), self.scratch_shown)
    }

    /// (number, is current, has panes, urgent, printed while not shown, name)
    /// for each listed workspace.
    /// The name is the one given (rename_workspace), else the program in the
    /// workspace's focused pane, unless the module says `label = "number"`.
    pub fn workspace_list(&self) -> Vec<(u8, bool, bool, bool, bool, Option<String>)> {
        let mut nums: Vec<u8> = self
            .workspaces
            .iter()
            .filter(|(n, ws)| **n == self.current || !ws.is_empty() || ws.name.is_some())
            .map(|(n, _)| *n)
            .collect();
        if self.config.workspaces_shown > 0 {
            nums.extend(1..=self.config.workspaces_shown);
            nums.sort_unstable();
            nums.dedup();
        }
        // A hidden one only while it is where you are, so you know where.
        nums.retain(|n| *n == self.current || !self.workspaces.get(n).is_some_and(|w| w.hidden));
        nums.into_iter()
            .map(|n| {
                let ws = self.workspaces.get(&n);
                (
                    n,
                    n == self.current,
                    ws.is_some_and(|w| !w.is_empty()),
                    ws.is_some_and(|w| w.urgent),
                    ws.is_some_and(|w| w.activity),
                    ws.and_then(|w| w.name.clone()).or_else(|| {
                        if self.config.workspaces_numbers_only {
                            return None;
                        }
                        let id = ws?.focused?;
                        self.programs.get(&id).cloned()
                    }),
                )
            })
            .collect()
    }

    // ---- geometry ----------------------------------------------------------

    /// Where the bar is drawn now, if anywhere. A ranma whose workspaces an
    /// outer ranma shows draws none while its terminal has focus, and draws it
    /// over the bottom row when it has not (see `nested`).
    pub fn bar_rect(&self) -> Option<Rect> {
        if self.bar_yielded() && !self.bar_overlaid() {
            return None;
        }
        let closed = self.bar_row()?;
        Some(if self.bar_is_open() {
            self.opened(closed)
        } else {
            closed
        })
    }

    /// The bar's rows: where the chrome puts them, or, for a yielded bar drawn
    /// over the panes, the edge row the theme names.
    fn bar_row(&self) -> Option<Rect> {
        if !self.bar_yielded() {
            return self.chrome().bar;
        }
        let s = self.screen;
        match self.config.theme.bar.position {
            BarPosition::Hidden => None,
            _ if s.h == 0 => None,
            BarPosition::Top => Some(Rect::new(s.x, s.y, s.w, 1)),
            // An outer ranma too old to label borders: a side bar over the
            // panes would hide whole columns of them, so it is the row here.
            BarPosition::Bottom | BarPosition::Left | BarPosition::Right => {
                Some(Rect::new(s.x, s.bottom() - 1, s.w, 1))
            }
        }
    }

    /// The area panes are laid out in: the screen minus the bar and outer gaps.
    fn workspace_area(&self) -> Rect {
        self.desk_area().inset_sides(self.config.theme.gaps.outer())
    }

    /// The workspace before its outer gaps: what the background covers.
    pub fn desk_area(&self) -> Rect {
        // What the bar, toolbars and monocle strip leave (see `chrome`). A
        // yielded bar keeps no row: focus coming and going must not resize the
        // panes, so the bar is drawn over them when it shows at all.
        let mut a = self.chrome().workspace;
        // The settings panel takes its side of the screen (or, peeking, its
        // three rows), and the panes are laid out beside it: what an edit to
        // gaps or borders does is seen as it is made.
        if let Some(st) = &self.settings {
            let (px, py, pw, ph) = st.panel.rect(self.off_bar());
            if st.panel.peek {
                a.h = a.h.min(py.saturating_sub(a.y));
            } else if pw < a.w {
                a.w = px.saturating_sub(a.x).min(a.w);
            }
            let _ = ph;
        }
        a
    }

    /// Where the splash goes, and the keys it names: on a shown workspace
    /// with nothing tiled and nothing focused, the state in which Enter opens
    /// a shell (`enter_opens_pane`). `None` when there is no splash to draw.
    pub fn splash(&self) -> Option<(Rect, Vec<(String, &'static str)>)> {
        if !self.config.settings.splash || self.focused().is_some() {
            return None;
        }
        let mut keys = vec![("Enter".to_string(), "open a shell")];
        if let Some(k) = self.help_key() {
            keys.push((k, "every key"));
        }
        Some((self.workspace_area(), keys))
    }

    /// The key that opens help, as typed: a global bind as it is, a WM bind
    /// after the leader. The shortest wins, then the first in order.
    fn help_key(&self) -> Option<String> {
        let is_help = |b: &config::Bind| {
            matches!(
                b.action,
                config::BindAction::Builtin(crate::action::Action::Help)
            )
        };
        let leader = &self.config.settings.leader;
        self.config
            .global_binds
            .iter()
            .filter(|(_, b)| is_help(b))
            .map(|(c, _)| c.to_string())
            .chain(
                self.config
                    .binds
                    .iter()
                    .filter(|(_, b)| is_help(b))
                    .map(|(c, _)| format!("{leader} {c}")),
            )
            .min_by(|a, b| a.len().cmp(&b.len()).then(a.cmp(b)))
    }

    fn scratch_area(&self) -> Rect {
        self.workspace_area().centered(80, 80)
    }

    /// The window a second press (or tap) on the same place must come in to
    /// be a double one (`mouse_double_click`, card c432): mouse binds'
    /// `double`, word and line selection, a touch double tap.
    pub(super) fn double_click(&self) -> Duration {
        self.config.settings.mouse_double_click
    }

    /// Lines one notch of the wheel scrolls (`mouse_wheel_lines`, card
    /// c429): through scrollback, in copy mode, and as arrow keys in a
    /// full-screen program that takes none.
    fn wheel_lines(&self) -> i32 {
        i32::from(self.config.settings.mouse_wheel_lines)
    }

    /// The cells a border takes off each side of a tile or a float,
    /// `[top, right, bottom, left]` (`border.edges`, `floating_edges`).
    pub fn insets(&self, floating: bool) -> [u16; 4] {
        self.config.theme.border.insets(floating)
    }

    /// The edges and the padding, `[top, right, bottom, left]`: what a pane
    /// gives up to show its text.
    pub fn text_insets(&self, floating: bool) -> [u16; 4] {
        let (e, p) = (self.insets(floating), self.config.theme.panes.pad());
        [0, 1, 2, 3].map(|i| e[i] + p[i])
    }

    pub fn frame(&self) -> Frame {
        let mut f = Frame::default();
        let area = self.workspace_area();
        let gap = self.config.theme.gaps.inner;
        let pad = self.config.theme.panes.pad();
        let with_pad = |s: [u16; 4]| [0, 1, 2, 3].map(|i| s[i] + pad[i]);
        let (tile, float) = (with_pad(self.insets(false)), with_pad(self.insets(true)));
        let focused = self.focused();
        let frameless = self.frameless();
        let view = |id, outer: Rect, floating| {
            // A frameless pane is a ranma inside drawing its own frame.
            let (sides, pad) = match (Some(id) == frameless, floating) {
                (true, _) => ([0; 4], [0; 4]),
                (false, true) => (float, pad),
                (false, false) => (tile, pad),
            };
            PaneView {
                id,
                outer,
                inner: outer.inset_sides(sides),
                focused: Some(id) == focused,
                floating,
                pad,
            }
        };

        if let Some(ws) = self.workspaces.get(&self.current) {
            let full = ws.focused.filter(|f| ws.fullscreen && ws.contains(*f));
            let lay = ws.tree.layout_full(area, gap);
            let monocle = self.layout_of(ws) == Layout::Monocle;
            let strip = self.strip_here() && ws.tree.is_strip();
            match full {
                None if strip => {
                    self.strip_frame(&mut f, view);
                    for (id, r) in &ws.floating {
                        f.views.push(view(*id, r.clamp_into(area), true));
                    }
                }
                Some(fid) if strip => {
                    f.views.push(view(fid, area, false));
                    for (id, r) in self.strip_sizes() {
                        if id != fid {
                            f.hidden.push((id, r));
                        }
                    }
                    for (id, r) in &ws.floating {
                        if *id != fid {
                            f.hidden.push((*id, r.clamp_into(area).inset_sides(float)));
                        }
                    }
                }
                None if monocle => {
                    let tiles = ws.tree.panes();
                    let shown = self.lone_tile(ws);
                    // Its own row(s) when the chrome gave it some, else
                    // folded into the bar (see `chrome`).
                    if let Some(rect) = self.strip_row() {
                        let order = ws.panes();
                        f.tab_bars.push(TabBar {
                            rect,
                            active: order
                                .iter()
                                .position(|p| Some(*p) == ws.focused)
                                .unwrap_or(0),
                            tabs: order,
                        });
                    }
                    let body = area;
                    for id in tiles {
                        if Some(id) == shown {
                            f.views.push(view(id, body, false));
                        } else {
                            // Sized as if shown: switching does not resize it.
                            f.hidden.push((id, body.inset_sides(tile)));
                        }
                    }
                    for (id, r) in &ws.floating {
                        f.views.push(view(*id, r.clamp_into(area), true));
                    }
                }
                Some(fid) => {
                    f.views.push(view(fid, area, false));
                    for (id, r) in lay.visible.iter().chain(&lay.hidden) {
                        if *id != fid {
                            f.hidden.push((*id, r.inset_sides(tile)));
                        }
                    }
                    for (id, r) in &ws.floating {
                        if *id != fid {
                            f.hidden.push((*id, r.clamp_into(area).inset_sides(float)));
                        }
                    }
                }
                None => {
                    for (id, r) in lay.visible {
                        f.views.push(view(id, r, false));
                    }
                    f.hidden
                        .extend(lay.hidden.iter().map(|(id, r)| (*id, r.inset_sides(tile))));
                    f.tab_bars = lay.tab_bars;
                    for (id, r) in &ws.floating {
                        f.views.push(view(*id, r.clamp_into(area), true));
                    }
                }
            }
        }

        // The scratchpad is a layer of free floats over whatever is shown.
        if self.scratch_shown {
            for (id, r) in &self.scratch.floating {
                f.views.push(view(*id, r.clamp_into(area), true));
            }
        }
        if self.tabs_in_title() {
            give_back_tab_rows(&mut f, tile);
        }
        f
    }

    /// Rects of the panes focus can move between: the active layer only.
    fn focus_rects(&self) -> Vec<(PaneId, Rect)> {
        let active = self.active();
        self.frame()
            .views
            .into_iter()
            .filter(|v| active.contains(v.id))
            .map(|v| (v.id, v.outer))
            .collect()
    }

    /// Push the current layout down to every PTY and note what is visible.
    fn relayout(&mut self) {
        self.note_snapshot(Instant::now());
        // The master layout is a shape kept by policy: whatever changed the tree
        // (a pane opened, closed or moved in) is put back into it here.
        let ratio = self.config.settings.master_ratio;
        for ws in self.workspaces.values_mut() {
            if self.config.layout_for(ws.layout) == Layout::Master {
                ws.tree.arrange_master(ratio);
            }
        }
        // And a policy in Lua, when the workspace's shape changed.
        self.arrange_placements();
        // A strip, likewise; and out of one when the layout changed.
        self.arrange_strips();
        self.follow_view();
        let frame = self.frame();
        let sizes: Vec<(PaneId, Rect)> = frame
            .views
            .iter()
            .map(|v| (v.id, v.inner))
            .chain(frame.hidden.iter().copied())
            .collect();
        let mut resized = Vec::new();
        for (id, inner) in sizes {
            // Panes being resized by the mouse keep their PTY size until the
            // button is released: one resize, not one per mouse event.
            match self.drag {
                Some(Drag::Resize { id: d, .. }) if d == id => continue,
                Some(Drag::Edge { .. }) => continue,
                _ => {}
            }
            if let Some(p) = self.panes.get_mut(&id)
                && p.resize(Size {
                    cols: inner.w,
                    rows: inner.h,
                })
            {
                resized.push((id, p.size));
            }
        }
        for (id, size) in resized {
            self.emit(HookEvent::PaneResize, |t| {
                t.set("pane", id)?;
                t.set("cols", size.cols)?;
                t.set("rows", size.rows)
            });
        }
        // A peek is on screen too: its output is worth a frame.
        let before = std::mem::take(&mut self.visible);
        self.visible = frame
            .views
            .iter()
            .map(|v| v.id)
            .chain(frame.peeks.iter().map(|p| p.id))
            .collect();
        // Out of sight a pane stops sending wakeups, so a screen it changed
        // meanwhile is noticed as it comes back into view.
        let shown: Vec<PaneId> = self.visible.difference(&before).copied().collect();
        for id in shown {
            self.note_screen(id);
        }
        self.dirty = true;
    }

    /// Rebuild the current workspace's tiles into a preset (DESIGN.md,
    /// "Layouts"). Refused where it could not last: the scratchpad has no
    /// tiles, and `layout = "master"` puts its own shape back.
    fn select_layout(&mut self, p: Preset) {
        if self.scratch_shown {
            self.status = Some("scratchpad panes always float".into());
        } else if self.layout_here() == Layout::Master && p != Preset::MainVertical {
            self.status = Some(format!(
                "{}: layout \"master\" keeps its own shape",
                p.name()
            ));
        } else {
            let ratio = self.config.settings.master_ratio;
            let ws = self.active_mut();
            ws.preset = Some(p);
            ws.fullscreen = false;
            ws.tree.apply_preset(p, ratio);
            self.relayout();
        }
        self.dirty = true;
    }

    pub fn fullscreen(&self) -> bool {
        !self.scratch_shown && self.active().fullscreen
    }

    pub fn focused_title(&self) -> Option<&str> {
        self.focused()
            .and_then(|f| self.panes.get(&f))
            .map(|p| p.label())
    }

    // ---- panes ---------------------------------------------------------------

    pub fn open_pane(&mut self, command: Option<&str>) -> Result<()> {
        self.open_pane_at(command, None, None).map(|_| ())
    }

    /// Open a pane; with `side`, on that side of the focused tile rather than
    /// where the layout would put it.
    /// With `cwd`, it starts there instead of in the focused pane's directory.
    /// Returns the new pane.
    pub fn open_pane_at(
        &mut self,
        command: Option<&str>,
        side: Option<Dir>,
        cwd: Option<std::path::PathBuf>,
    ) -> Result<PaneId> {
        self.open_pane_with(command, side, cwd, &[], None)
    }

    /// `open_pane_at` with variables for the child's environment, and with
    /// `float` (width and height in percent) centred in the floating layer.
    /// A float, asked for here or by a command rule, goes straight into the
    /// floating layer and never into the tree: tiling it first and lifting it
    /// out would resize every tile twice.
    pub(super) fn open_pane_with(
        &mut self,
        command: Option<&str>,
        side: Option<Dir>,
        cwd: Option<std::path::PathBuf>,
        env: &[(String, String)],
        float: Option<(u16, u16)>,
    ) -> Result<PaneId> {
        let spawn_cwd = cwd.or_else(|| {
            self.focused()
                .or(self.last_focused)
                .and_then(|f| self.panes.get(&f))
                .and_then(|p| p.cwd())
        });
        let id = self.next_id;
        self.next_id += 1;
        let focused = self.focused().filter(|f| self.active().tree.contains(*f));
        let focused_rect = focused.and_then(|f| {
            self.frame()
                .views
                .into_iter()
                .find(|v| v.id == f)
                .map(|v| v.outer)
        });
        let placement = match self.layout_here() {
            Layout::Dwindle => Placement::Dwindle,
            // i3's default for a fresh split is side by side.
            Layout::Manual => Placement::Manual(Split::Horizontal),
            // Placed after the focused pane in tree order, then put into the
            // master shape by relayout: it joins the stack after the focused one.
            Layout::Master => Placement::Dwindle,
            // Placed as dwindle would, so the tiling is there to go back to.
            Layout::Monocle => Placement::Dwindle,
            // Not used: a strip opens a column (below).
            Layout::Scrolling => Placement::Dwindle,
            // Placed as dwindle would, then given the policy's tree by
            // relayout; dwindle is also what a failing policy leaves.
            Layout::Lua(_) => Placement::Dwindle,
        };
        let strip = self.strip_here();
        let width = self.config.settings.scroll_width.weight();
        let area = self.workspace_area();
        let in_scratch = self.scratch_shown;
        // Rules act outside the scratchpad, and the last to match places it,
        // as when they are applied one after another.
        let ruled = command.filter(|_| !in_scratch).and_then(|c| {
            self.config
                .rules
                .iter()
                .rev()
                .find(|r| r.float && r.matches_command(c))
                .map(|r| r.size.unwrap_or((60, 60)))
        });
        let ws = self.active_mut();
        let float_rect = if in_scratch {
            // Everything in the scratchpad floats: a new pane joins the pile.
            let (w, h) = float.unwrap_or((80, 80));
            Some(ws.cascade(area, w, h))
        } else {
            float
                .map(|(w, h)| area.centered(w, h))
                .or_else(|| ruled.map(|(w, h)| ws.cascade(area, w, h)))
        };
        match (side, focused) {
            _ if float_rect.is_some() => ws.floating.push((id, float_rect.unwrap())),
            // A strip: a new column beside the focused one; up and down, a
            // window in its column.
            (Some(dir @ (Dir::Left | Dir::Right)), f) if strip => {
                ws.tree.strip_open(id, f, dir == Dir::Left, width);
            }
            (None, f) if strip => ws.tree.strip_open(id, f, false, width),
            (Some(dir), Some(f)) => {
                ws.tree.insert_beside(id, f, dir);
            }
            _ => ws.tree.insert(id, focused, focused_rect, placement),
        }
        ws.fullscreen = false;

        // Spawn at the size the layout gives it, so the program starts at its real
        // size instead of getting a resize immediately after starting.
        let size = self.frame().views.into_iter().find(|v| v.id == id).map_or(
            Size { cols: 80, rows: 24 },
            |v| Size {
                cols: v.inner.w,
                rows: v.inner.h,
            },
        );
        // Where the focused pane's shell is now, as captured before this pane
        // took focus: a new pane continues where you were working.
        let s = &self.config.settings;
        let opts = SpawnOptions {
            shell: s.shell.as_deref(),
            command,
            scrollback_lines: s.scrollback_lines,
            cwd: spawn_cwd,
            env,
        };
        match Pane::spawn(id, size, &opts, self.tx.clone()) {
            Ok(pane) => {
                let s = &self.config.settings;
                pane.set_options(s.scrollback_lines, &s.word_separators);
                self.panes.insert(id, pane);
                self.focus(id);
                self.relayout();
                if let Some(cmd) = command {
                    self.apply_command_rules(id, cmd, true);
                }
                let ws = if self.scratch_shown {
                    SCRATCHPAD
                } else {
                    self.current
                };
                self.emit(HookEvent::PaneOpen, |t| {
                    t.set("pane", id)?;
                    t.set("workspace", ws)
                });
                Ok(id)
            }
            Err(e) => {
                let ws = self.active_mut();
                ws.tree.remove(id);
                ws.floating.retain(|(p, _)| *p != id);
                self.relayout();
                Err(e)
            }
        }
    }

    /// Where focus goes when `id` leaves a visible workspace: for a float, the
    /// float now on top, the one the eye lands on in a pile (a geometric
    /// neighbour there is usually buried under it); for a tile, the neighbour
    /// the eye lands on (left, up, right, down); else any pane left there.
    fn successor(&self, ws_num: u8, id: PaneId) -> Option<PaneId> {
        let ws = if ws_num == SCRATCHPAD {
            &self.scratch
        } else {
            self.workspaces.get(&ws_num)?
        };
        if ws.is_floating(id)
            && let Some((top, _)) = ws.floating.iter().rev().find(|(p, _)| *p != id)
        {
            return Some(*top);
        }
        let rects: Vec<(PaneId, Rect)> = self
            .frame()
            .views
            .into_iter()
            .filter(|v| ws.contains(v.id))
            .map(|v| (v.id, v.outer))
            .collect();
        [Dir::Left, Dir::Up, Dir::Right, Dir::Down]
            .into_iter()
            .find_map(|d| layout::neighbour(&rects, id, d))
            .or_else(|| ws.panes().into_iter().find(|p| *p != id))
    }

    /// Remove a pane from whichever workspace holds it and fix that one's focus.
    /// Returns the workspace it was in and its float rect if it floated.
    fn detach(&mut self, id: PaneId) -> Option<(u8, Option<Rect>)> {
        let n = self.locate(id)?;
        let next = self.successor(n, id);
        let ws = self.ws_mut(n);
        let was = ws.take(id)?;
        if ws.focused == Some(id) {
            ws.focused = next.filter(|p| *p != id);
            // A focused float is never left under another: typing into a pane
            // you cannot see is the one thing focus must not do.
            if let Some(f) = ws.focused {
                ws.raise(f);
            }
        }
        ws.fullscreen &= ws.focused.is_some();
        Some((n, was))
    }

    /// Drop empty workspaces other than the current one, and hide an empty scratchpad.
    fn tidy(&mut self) {
        let cur = self.current;
        self.workspaces
            .retain(|n, ws| *n == cur || !ws.is_empty() || ws.name.is_some() || ws.hidden);
        if self.scratch.is_empty() {
            self.scratch_shown = false;
        }
    }

    fn close_pane(&mut self, id: PaneId) {
        let n = match self.detach(id) {
            Some((n, _)) => n,
            None if self.detach_hidden(id) => 0,
            None => return,
        };
        if self.copy.as_ref().is_some_and(|c| c.pane == id) {
            self.copy = None;
            if self.mode == Mode::Copy {
                self.mode = Mode::Normal;
            }
        }
        self.panes.remove(&id);
        self.rules_applied.retain(|(p, _)| *p != id);
        self.pane_groups.remove(&id);
        self.pane_looks.remove(&id);
        self.pane_ended(id);
        // A popup gives focus back to the pane it was opened from, if that is
        // still in the workspace shown, rather than to whichever neighbour.
        if let Some(back) = self.return_focus.remove(&id)
            && self.active().contains(back)
        {
            self.focus(back);
        }
        self.return_focus.retain(|_, to| *to != id);
        self.kept.remove(&id);
        self.synced.remove(&id);
        self.reports.remove(&id);
        self.inner_terminals.remove(&id);
        if self.panes.is_empty() {
            self.quit = true;
            return;
        }
        self.tidy();
        self.drop_empty_sessions();
        self.relayout();
        self.emit(HookEvent::PaneClose, |t| {
            t.set("pane", id)?;
            t.set("workspace", n)
        });
    }

    /// Focus a pane in the active workspace: reveal its tab, raise it if it floats.
    /// Focus the next or previous pane of the active layer, wrapping.
    fn focus_cycle(&mut self, forward: bool) {
        let order = self.active().panes();
        let Some(at) = self
            .focused()
            .and_then(|f| order.iter().position(|p| *p == f))
        else {
            return;
        };
        let n = order.len();
        let next = if forward {
            (at + 1) % n
        } else {
            (at + n - 1) % n
        };
        if next != at {
            self.active_mut().fullscreen = false;
            self.focus(order[next]);
            self.relayout();
        }
    }

    /// A pane's name on a tab or strip chip: its label, `◇` before a float.
    pub fn chip_label(&self, id: PaneId) -> String {
        let title = self
            .panes
            .get(&id)
            .map(|p| p.label())
            .filter(|t| !t.is_empty())
            .unwrap_or("shell");
        if self.active().floating.iter().any(|(f, _)| *f == id) {
            format!("◇ {title}")
        } else {
            title.to_string()
        }
    }

    fn focus(&mut self, id: PaneId) {
        let ws = self.active_mut();
        if !ws.contains(id) {
            return;
        }
        ws.focused = Some(id);
        if ws.tree.contains(id) {
            ws.last_tile = Some(id);
        }
        ws.tree.reveal(id);
        ws.raise(id);
        self.dirty = true;
    }

    /// The ranma in the workspace under the shown scratchpad, which keeps its
    /// focus. To a ranma, focus means "the bar around you shows your
    /// workspaces"; told otherwise, it drew its own bar over its bottom row the
    /// moment the scratchpad opened, and took it away again when it closed.
    /// The scratchpad is a layer over the workspace and leaves it as it was.
    fn held_focus(&self) -> Option<PaneId> {
        if !self.scratch_shown {
            return None;
        }
        let id = self.workspaces.get(&self.current)?.focused?;
        self.reports_from(id).then_some(id)
    }

    fn focused_pane(&self) -> Option<&Pane> {
        self.focused().and_then(|f| self.panes.get(&f))
    }

    pub(super) fn switch_workspace(&mut self, target: u8) {
        self.scratch_shown = false;
        if target == self.current {
            return;
        }
        self.current = target;
        let ws = self.workspaces.entry(target).or_default();
        ws.urgent = false;
        ws.activity = false;
        self.tidy();
        self.relayout();
    }

    /// Remember where `workspace last` and `focus last` go back to: the
    /// workspace shown before, within one session, and per layer the pane
    /// focused before. Read off what changed, so a click, a hook or a
    /// switcher counts as much as a key.
    fn note_last(&mut self, before: &Observed, now: &Observed) {
        if before.session != now.session {
            return;
        }
        if before.workspace != now.workspace {
            self.last_workspace = Some(before.workspace);
            return;
        }
        if let (Some(was), Some(is)) = (before.focus, now.focus)
            && was != is
            && self.active().contains(was)
            && self.active().contains(is)
        {
            self.active_mut().last_pane = Some(was);
        }
    }

    pub(super) fn resolve(&self, t: &WorkspaceTarget) -> u8 {
        match t {
            WorkspaceTarget::Last => self.last_workspace.unwrap_or(self.current),
            WorkspaceTarget::Index(n) => *n,
            // Relative moves stay among 1-10, wrapping, like a row of keys,
            // and pass over hidden ones.
            WorkspaceTarget::Next | WorkspaceTarget::Prev => {
                let step = |n: u8| match t {
                    WorkspaceTarget::Next if n >= 10 => 1,
                    WorkspaceTarget::Next => n + 1,
                    _ if n <= 1 => 10,
                    _ => n - 1,
                };
                let hidden = |n: &u8| self.workspaces.get(n).is_some_and(|w| w.hidden);
                let mut n = step(self.current.clamp(1, 10));
                for _ in 0..10 {
                    if !hidden(&n) {
                        break;
                    }
                    n = step(n);
                }
                n
            }
            WorkspaceTarget::Empty => (1..=99u8)
                .find(|n| self.workspaces.get(n).is_none_or(|w| w.is_empty()))
                .unwrap_or(self.current),
        }
    }

    /// Move the focused pane to workspace `target` (0 is the scratchpad).
    fn move_focused_to(&mut self, target: u8, follow: bool) {
        if let Some(id) = self.focused() {
            self.move_pane_to(id, target, follow);
        }
    }

    /// Move a pane of the shown session to workspace `target` (0 is the scratchpad).
    pub(super) fn move_pane_to(&mut self, id: PaneId, target: u8, follow: bool) {
        if self.locate(id).is_none_or(|from| from == target) {
            return;
        }
        let Some((_, float)) = self.detach(id) else {
            return;
        };
        let area = self.workspace_area();
        let gap = self.config.theme.gaps.inner;
        let ws = self.ws_mut(target);
        match float {
            // A float stays where it was, wherever it goes.
            Some(r) => ws.floating.push((id, r)),
            // Everything in the scratchpad floats: a tile sent there joins the pile.
            None if target == SCRATCHPAD => {
                let r = ws.cascade(area, 80, 80);
                ws.floating.push((id, r));
            }
            None => {
                let anchor = ws.focused.filter(|f| ws.tree.contains(*f));
                let rect = anchor.and_then(|a| {
                    ws.tree
                        .layout(area, gap)
                        .into_iter()
                        .find(|(p, _)| *p == a)
                        .map(|(_, r)| r)
                });
                ws.tree.insert(id, anchor, rect, Placement::Dwindle);
            }
        }
        ws.focused = Some(id);
        ws.fullscreen = false;
        if follow && target != SCRATCHPAD {
            self.switch_workspace(target);
        }
        self.tidy();
        self.relayout();
    }

    fn toggle_floating(&mut self) {
        if self.scratch_shown {
            self.status = Some("scratchpad panes always float".into());
            return;
        }
        if let Some(id) = self.focused() {
            self.toggle_floating_pane(id);
        }
    }

    /// Give the focused pane a new float rect, computed from its current one.
    /// A tile is floated first: asking to snap a pane is asking for it to float.
    fn place_float(&mut self, place: impl FnOnce(Rect) -> Rect) {
        let Some(id) = self.focused() else {
            return;
        };
        if !self.active().is_floating(id) {
            self.toggle_floating_pane(id);
        }
        if let Some(r) = self.active_mut().float_rect_mut(id) {
            *r = place(*r);
        }
        self.relayout();
    }

    // ---- events --------------------------------------------------------------

    pub fn handle(&mut self, ev: AppEvent) {
        match &ev {
            AppEvent::Pane(..) => self.note_programs(Instant::now(), false),
            AppEvent::Input(ev) => {
                let now = Instant::now();
                self.note_programs(now, true);
                if snapshots::is_typing(ev) {
                    self.someone_typed(now);
                }
                self.note_snapshot(now);
            }
            _ => {}
        }
        match ev {
            AppEvent::Input(ev) => self.handle_input(ev),
            AppEvent::InputClosed => self.quit = true,
            AppEvent::Pane(id, ev) => self.handle_pane_event(id, ev),
            AppEvent::Job { id, event } => self.job_event(id, event),
            AppEvent::Module {
                name,
                generation,
                text,
            } => {
                self.module_running.remove(&name);
                if generation == self.module_generation {
                    let seg = match text {
                        Ok(line) => {
                            let fmt = match self.config.modules.get(&name).map(|m| &m.kind) {
                                Some(ModuleKind::Exec { format, .. }) => format.clone(),
                                _ => None,
                            };
                            vec![Piece::new(
                                bar::format_output(fmt.as_deref(), &line),
                                Style::Normal,
                            )]
                        }
                        Err(e) => {
                            crate::journal::error(format!("module {name}: {e}"));
                            vec![
                                Piece::new(format!("{name}: {e}"), Style::Urgent)
                                    .on_click(Click::Logs),
                            ]
                        }
                    };
                    self.set_module_value(name, seg);
                }
            }
            AppEvent::Toast {
                text,
                level,
                timeout,
            } => self.toast(text, level, timeout),
            AppEvent::Action(a) => self.run_action(a),
            AppEvent::Query(q, reply) => self.answer(q, reply),
            AppEvent::Mark(id, m) => self.pane_mark(id, m),
            AppEvent::UpdateAvailable(b) => self.update_found(b),
            AppEvent::Servers(list) => self.open_server_switcher(list),
            AppEvent::Pasted { id, result } => self.pasted(id, result),
            AppEvent::Fetched { id, result } => self.fetched(id, result),
            // The event loop (run.rs) deals with clients itself.
            AppEvent::Attach { .. }
            | AppEvent::Upgrade { .. }
            | AppEvent::ClientInput(..)
            | AppEvent::ClientGone(..)
            | AppEvent::Status(_) => {}
            AppEvent::Terminate(sig) => self.terminate(sig),
            AppEvent::ConfigChanged => self.reload_at = Some(Instant::now() + RELOAD_DEBOUNCE),
        }
        self.after_event();
    }

    /// Fire hooks for whatever the event changed, and refresh state-driven modules.
    /// With no bar on screen (a profile or theme hiding it), a bar message
    /// has nowhere to show: it becomes a toast, as `ranma.toast` would make,
    /// instead of being lost (zen.ranma's hidden bar, c241).
    fn status_without_a_bar(&mut self) {
        if self.status.is_some() && self.bar_row().is_none() {
            let text = self.status.take().expect("checked");
            self.status_seen = None;
            self.toast(text, crate::toast::Level::Normal, None);
        }
    }

    /// The bar modules on screen: placed in the bar, with a bar showing.
    fn shown_modules(&self) -> std::collections::BTreeSet<String> {
        if self.bar_row().is_none() {
            return Default::default();
        }
        self.config.bar.all().cloned().collect()
    }

    /// Tell plugins which of their modules came on screen or went off it:
    /// a profile switch, a reload, the bar hidden or shown.
    fn note_shown_modules(&mut self) {
        let now = self.shown_modules();
        if now == self.modules_shown {
            return;
        }
        let was = std::mem::replace(&mut self.modules_shown, now.clone());
        for name in now.difference(&was) {
            let name = name.clone();
            self.emit(HookEvent::ModuleShown, |t| t.set("name", name));
        }
        for name in was.difference(&now) {
            let name = name.clone();
            self.emit(HookEvent::ModuleHidden, |t| t.set("name", name));
        }
    }

    fn after_event(&mut self) {
        self.status_without_a_bar();
        // A pane is urgent until it is the one you are in.
        if let Some(f) = self.focused()
            && self.urgent_panes.remove(&f)
        {
            self.dirty = true;
        }
        self.rerun_pieces_on_states();
        self.note_shown_modules();
        // A strip's view follows focus however it moved: a click, a hook, a
        // switcher. Relaid out, since what is on screen changed.
        if self.follow_view() {
            self.relayout();
        }
        // A nested ranma's report, focus or a pane closing can change which
        // pane is drawn without a border, and so the size of that pane.
        let frameless = self.frameless();
        if frameless != self.frameless_was {
            self.frameless_was = frameless;
            self.relayout();
        }
        // Copy mode belongs to one pane; it ends when that pane is no longer the
        // focused one (switched away by a click, a hook, a workspace change).
        if self
            .copy
            .as_ref()
            .is_some_and(|c| Some(c.pane) != self.focused())
        {
            self.exit_copy_mode();
        }
        if self
            .hints
            .as_ref()
            .is_some_and(|h| Some(h.pane) != self.focused())
        {
            self.exit_hints();
        }
        if self
            .numbers
            .as_ref()
            .is_some_and(|n| n.from != self.focused())
        {
            self.hide_pane_numbers();
        }
        let now = Observed {
            engaged: self.engaged(),
            session: self.session_name().to_string(),
            focus: self.focused(),
            held: self.held_focus(),
            workspace: self.current,
            mode: self.mode,
            user_mode: self.user_mode.clone(),
            title: self.focused_title().unwrap_or("").to_string(),
            inner_host: self
                .focused()
                .and_then(|f| self.panes.get(&f))
                .and_then(|p| p.inner_host())
                .map(str::to_string),
            panes: self.panes.len(),
        };
        if now == self.observed {
            return;
        }
        self.announce();
        let before = std::mem::replace(&mut self.observed, now.clone());
        if now.focus.is_some() {
            self.last_focused = now.focus;
        }
        self.note_last(&before, &now);

        // Programs that asked for focus events get them, as in any terminal.
        // A held pane counts as focused: it hears nothing while the scratchpad
        // comes and goes over it.
        let had = [before.focus, before.held];
        let has = [now.focus, now.held];
        for (id, gained) in had
            .iter()
            .flatten()
            .filter(|id| !has.contains(&Some(**id)))
            .map(|id| (*id, false))
            .chain(
                has.iter()
                    .flatten()
                    .filter(|id| !had.contains(&Some(**id)))
                    .map(|id| (*id, true)),
            )
        {
            if let Some(p) = self.panes.get(&id)
                && let Some(b) = input::encode_focus(gained, p.modes())
            {
                p.write(b);
            }
        }
        if now.focus != before.focus {
            self.emit(HookEvent::FocusChange, |t| {
                t.set("pane", now.focus)?;
                t.set("previous", before.focus)
            });
        }
        if now.session != before.session {
            self.emit_session_switch(now.session.clone(), before.session.clone());
        }
        if now.workspace != before.workspace {
            self.emit(HookEvent::WorkspaceChange, |t| {
                t.set("workspace", now.workspace)?;
                t.set("previous", before.workspace)
            });
        }
        if now.mode != before.mode || now.user_mode != before.user_mode {
            // A user mode by its name; WM mode's own is "wm", copy mode's
            // "copy", as ranma.state() names them. Copy mode was once
            // silent here, and a plugin tracking the mode missed its end.
            let mode = match (&now.user_mode, now.mode) {
                (Some(m), _) => m.clone(),
                (None, Mode::Wm) => "wm".into(),
                (None, Mode::Copy) => "copy".into(),
                (None, Mode::Normal) => "normal".into(),
            };
            self.emit(HookEvent::ModeChange, |t| t.set("mode", mode));
        }
        self.render_state_modules();
        self.dirty = true;
    }

    fn handle_pane_event(&mut self, id: PaneId, ev: TermEvent) {
        let visible = self.visible.contains(&id);
        match &ev {
            TermEvent::Wakeup => {
                self.note_activity(id);
                self.mark_activity(id, visible);
                self.note_printed(id);
                self.watch_output(id);
                self.note_screen(id);
            }
            TermEvent::Bell => {
                if self.focused() != Some(id) {
                    self.urgent_panes.insert(id);
                    self.dirty = true;
                }
                let (workspace, title) = (self.workspace_of(id), self.label_of(id));
                self.emit(HookEvent::Bell, |t| {
                    t.set("pane", id)?;
                    t.set("workspace", workspace)?;
                    t.set("visible", visible)?;
                    t.set("title", title)
                });
            }
            TermEvent::Title(new) => {
                let old = self.panes.get(&id).map(|p| p.title.clone());
                if old.as_deref().is_some_and(|o| o != new) {
                    let new = crate::pane::strip_nested_marker(new).to_string();
                    let old = old.map(|o| crate::pane::strip_nested_marker(&o).to_string());
                    let workspace = self.workspace_of(id);
                    self.emit(HookEvent::TitleChange, |t| {
                        t.set("pane", id)?;
                        t.set("workspace", workspace)?;
                        t.set("visible", visible)?;
                        t.set("title", new)?;
                        t.set("previous", old)
                    });
                }
            }
            _ => {}
        }
        let Some(pane) = self.panes.get_mut(&id) else {
            return;
        };
        match ev {
            // A pane nobody can see does not cost a frame. Its wakeup flag stays
            // set, so it sends no more wakeups until it is shown and drawn.
            TermEvent::Wakeup => self.dirty |= visible,
            // The same title again (a terminal's options set, which announces
            // it) changes nothing, and runs no title rules a second time.
            TermEvent::Title(t) if pane.title == t => {}
            TermEvent::Title(t) => {
                pane.title = t.clone();
                self.dirty |= visible;
                if !self.config.rules.is_empty() {
                    let clean = crate::pane::strip_nested_marker(&t).to_string();
                    self.apply_title_rules(id, &clean);
                }
            }
            TermEvent::ResetTitle => {
                pane.title.clear();
                self.dirty |= visible;
            }
            // Replies to queries the program made (device attributes, cursor
            // position): they go back to the program, not to the host.
            TermEvent::PtyWrite(s) => pane.write(crate::pane::pty_reply(s).into_bytes()),
            // A program asking for a colour (OSC 4/10/11/12). One it set itself
            // wins; otherwise the host's, since those are what it is drawn with.
            // Unknown stays unanswered, as before.
            TermEvent::ColorRequest(index, fmt) => {
                let own = pane.term.lock().colors()[index];
                let host =
                    self.host_colors
                        .get(index)
                        .map(|c| alacritty_terminal::vte::ansi::Rgb {
                            r: c.r,
                            g: c.g,
                            b: c.b,
                        });
                if let Some(rgb) = own.or(host) {
                    pane.write(fmt(rgb).into_bytes());
                }
            }
            TermEvent::TextAreaSizeRequest(fmt) => {
                let size = pane.size;
                // In pixels, from the driving terminal's cell (zero while
                // none has said), as the pane's TIOCGWINSZ reports it.
                let (cw, ch) = crate::graphics::known_cell_px().unwrap_or((0, 0));
                let reply = fmt(alacritty_terminal::event::WindowSize {
                    num_lines: size.rows,
                    num_cols: size.cols,
                    cell_width: cw,
                    cell_height: ch,
                });
                pane.write(reply.into_bytes());
            }
            TermEvent::Bell if !visible => {
                // A bell where you cannot see it gets a toast saying where.
                let title = pane.label().to_string();
                let place = match (self.locate(id), self.locate_hidden(id)) {
                    (Some(SCRATCHPAD), _) => "the scratchpad".to_string(),
                    (Some(n), _) => format!("workspace {n}"),
                    (None, Some((si, n))) => format!("{} · workspace {n}", self.sessions[si].name),
                    (None, None) => "a pane".to_string(),
                };
                let what = if title.is_empty() {
                    "bell".to_string()
                } else {
                    format!("bell: {title}")
                };
                self.toast(
                    format!("{what} ({place})"),
                    crate::toast::Level::Normal,
                    None,
                );
                if let Some(n) = self.locate(id).filter(|n| *n != SCRATCHPAD) {
                    self.ws_mut(n).urgent = true;
                    self.dirty = true;
                } else if let Some((si, n)) = self.locate_hidden(id)
                    && let Some(ws) = self.sessions[si].workspaces.get_mut(&n)
                {
                    ws.urgent = true;
                }
            }
            // A program copying to the clipboard (OSC 52, e.g. nvim's "+y over
            // SSH): passed on to the host terminal, which owns the clipboard.
            // Reading the clipboard back is refused, alacritty_terminal's default.
            TermEvent::ClipboardStore(_, text) => self.set_host_clipboard(&text, "osc52", Some(id)),
            TermEvent::ChildExit(status) => {
                self.pane_ended_alone(Instant::now());
                if let Some(code) = status.code() {
                    self.exit_codes.insert(id, code);
                }
                // The event loop reads what is left after this, then says
                // Exit: the pane stays then, with all of it on screen.
                if self.kept.contains(&id)
                    || self.config.settings.remain_on_exit.keeps(status.code())
                {
                    self.exited.insert(id, status);
                } else {
                    self.close_pane(id);
                }
            }
            TermEvent::Exit => match self.exited.remove(&id) {
                Some(status) => self.remain(id, status),
                None if self.dead.contains_key(&id) => {}
                None => self.close_pane(id),
            },
            // Clipboard (OSC 52) and colour queries: milestone 3.
            _ => {}
        }
    }

    /// What a pane's program said past the emulator: a command finished (for
    /// the `command_finished` hook), or a notification (a toast, named after
    /// the pane when it gives no title).
    fn pane_mark(&mut self, id: PaneId, m: crate::osc::Mark) {
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        match m {
            m @ (crate::osc::Mark::RanmaHello | crate::osc::Mark::RanmaReport(_)) => {
                self.nested_mark(id, m);
            }
            crate::osc::Mark::RanmaPasteImage => self.paste_image_asked(id),
            crate::osc::Mark::RanmaOpenHere(path) => self.open_here_asked(id, path),
            crate::osc::Mark::RanmaDownloadHere(path) => self.download_here_asked(id, path),
            crate::osc::Mark::RanmaToasts(json) => self.inner_toasts_came(id, &json),
            crate::osc::Mark::RanmaTerminals(json) => self.terminals_came(id, &json),
            // The reader puts tags into the output itself; none reach here.
            crate::osc::Mark::Tag { .. } => {}
            crate::osc::Mark::Graphics(body) => {
                let out = self.graphics.handle(id, &body, self.host_graphics);
                if !out.reply.is_empty() {
                    pane.write(out.reply);
                }
                self.graphics_out.extend(out.host);
                // Placeholders already on screen may name this image now.
                self.dirty = true;
            }
            crate::osc::Mark::CommandStarted { command } => {
                let workspace = self.workspace_of(id);
                let visible = self.visible.contains(&id);
                let title = pane.label().to_string();
                self.emit(HookEvent::CommandStarted, |t| {
                    t.set("pane", id)?;
                    t.set("workspace", workspace)?;
                    t.set("visible", visible)?;
                    t.set("title", title)?;
                    t.set("command", command)
                });
                self.rewatch(id);
            }
            crate::osc::Mark::Cwd { host, path } => self.saw_cwd(id, path, Some(host)),
            crate::osc::Mark::CommandFinished { exit, duration } => {
                // A shell that does not send OSC 7 still says when a command
                // ended, and `cd` is a command: look where it is now.
                if self.config.hooks.contains_key(&HookEvent::CwdChange)
                    && let Some(cwd) = pane.cwd()
                {
                    self.saw_cwd(id, cwd.display().to_string(), None);
                }
                let Some(pane) = self.panes.get(&id) else {
                    return;
                };
                let workspace = self
                    .locate(id)
                    .or_else(|| self.locate_hidden(id).map(|(_, n)| n));
                let visible = self.visible.contains(&id);
                let title = pane.label().to_string();
                self.emit(HookEvent::CommandFinished, |t| {
                    t.set("pane", id)?;
                    t.set("exit", exit)?;
                    t.set("duration", duration.as_secs_f64())?;
                    t.set("workspace", workspace)?;
                    t.set("visible", visible)?;
                    t.set("title", title)
                });
            }
            crate::osc::Mark::Notify { title, body } => {
                let title = if title.is_empty() {
                    pane.label().to_string()
                } else {
                    title
                };
                let (source, text) = match (title.is_empty(), body.is_empty()) {
                    (true, _) => (None, body),
                    (false, true) => (None, title),
                    (false, false) => (Some(title), body),
                };
                self.toasts.push_from(
                    source,
                    text,
                    crate::toast::Level::Normal,
                    self.config.settings.toast_timeout,
                    Instant::now(),
                );
                self.dirty = true;
            }
        }
    }

    fn handle_input(&mut self, ev: Event) {
        self.hold_toasts(&ev, Instant::now());
        self.side_bar_input(&ev, Instant::now());
        // An outer ranma's click on a module that shows this one's value:
        // before any modal, picker or mode, since none of them typed it.
        if let Event::Paste(text) = &ev
            && let Some(name) = crate::nestbar::click_in_paste(text, &self.click_token)
        {
            let name = name.to_string();
            self.click_module(&name);
            return;
        }
        // An outer ranma's click on its copy of one of this one's toasts.
        if let Event::Paste(text) = &ev
            && let Some(id) = crate::nestbar::toast_click_in_paste(text, &self.click_token)
        {
            self.click_toast(id);
            return;
        }
        // An outer ranma's toolbar button, for this one: run only what a
        // toolbar may send in, and pass it on if the focus here holds a
        // ranma too. Anything else in such a paste is dropped, not typed.
        if let Event::Paste(text) = &ev
            && let Some(action) = crate::nestbar::action_in_paste(text, &self.click_token)
        {
            if let Ok(a) = action.parse::<Action>()
                && a.forwarded()
            {
                self.run_toolbar_action(a);
            }
            return;
        }
        // A tooltip goes on any key; the key still does what it does. It
        // takes no keys: hovering over a shell must never swallow one.
        if matches!(ev, Event::Key(_)) && self.tooltip.take().is_some() {
            self.dirty = true;
        }
        // The slot (settings, a plugin's screen) has the keyboard while it is
        // open, unless it handed it to the panes; the leader and the mouse
        // outside it reach the workspace either way.
        let route = self.slot_route(&ev);
        if route == screen::Route::Done {
            return;
        }
        if route == screen::Route::Slot {
            // Text in the slot is selected as in a pane; a press still goes
            // on to the slot, a selection's drag and release stop here.
            match &ev {
                Event::Mouse(m) if self.picker.is_none() && self.slot_select_mouse(*m) => return,
                Event::Key(_) | Event::Paste(_) => self.clear_slot_selection(),
                _ => {}
            }
            if self.settings.is_some() {
                self.settings_input(ev);
                return;
            }
            // A plugin's screen, unless a prompt it opened is up.
            if self.picker.is_none() && self.screen_input(&ev) {
                return;
            }
        }
        // Toolbars answer taps in every mode, over an open picker too: the
        // button that opened a sheet closes it.
        if let Event::Mouse(m) = ev
            && self.toolbar_mouse(m)
        {
            return;
        }
        // An open picker takes the keyboard and the mouse, whatever the mode.
        if self.picker.is_some() {
            match ev {
                Event::Key(key) if key.kind != KeyEventKind::Release => self.picker_key(&key),
                Event::Paste(text) => self.picker_paste(&text),
                Event::Mouse(m) => self.picker_mouse(m),
                Event::Resize(w, h) => {
                    self.screen = Rect::new(0, 0, w, h);
                    self.relayout();
                }
                _ => {}
            }
            return;
        }
        // Pane numbers take the next key, as hints do: a number focuses its
        // pane, anything else (or a click) puts them away.
        if self.numbers.is_some() {
            match ev {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    return self.pane_number_key(&key);
                }
                Event::Mouse(m) if matches!(m.kind, MouseEventKind::Down(_)) => {
                    self.hide_pane_numbers()
                }
                Event::Paste(_) => return,
                _ => {}
            }
        }
        // Hints take the keyboard until a label is typed or Esc; any click,
        // or focus moving away, ends them.
        if self.hints.is_some() {
            match ev {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    return self.hint_key(&key);
                }
                Event::Mouse(m) if matches!(m.kind, MouseEventKind::Down(_)) => self.exit_hints(),
                Event::Paste(_) => return,
                _ => {}
            }
        }
        if self.mode == Mode::Copy {
            match ev {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    return self.copy_key(&key);
                }
                Event::Mouse(m) => match m.kind {
                    MouseEventKind::ScrollUp => return self.copy_scroll(self.wheel_lines()),
                    MouseEventKind::ScrollDown => return self.copy_scroll(-self.wheel_lines()),
                    // A click anywhere leaves copy mode and then acts as usual.
                    MouseEventKind::Down(_) => self.exit_copy_mode(),
                    _ => return,
                },
                Event::Paste(text) => return self.copy_paste(&text),
                _ => {}
            }
        }
        if self.hold_for_paste(&ev) {
            return;
        }
        match ev {
            Event::Key(key) => self.handle_key(key),
            Event::Paste(text) => self.paste(text),
            Event::FocusGained | Event::FocusLost => {
                let focused = ev == Event::FocusGained;
                let changed = focused != self.host_focused;
                self.host_focused = focused;
                self.dirty = true;
                if changed {
                    self.emit(HookEvent::ClientFocus, |t| t.set("focused", focused));
                }
                // Not to a ranma that reports here: to it, focus means "this
                // bar shows your workspaces", which the window losing focus
                // does not change. Told it anyway, it drew its own bar over
                // its bottom row, under this one's still showing it.
                if let Some(id) = self.focused()
                    && !self.reports_from(id)
                    && let Some(p) = self.panes.get(&id)
                    && let Some(b) = input::encode_focus(ev == Event::FocusGained, p.modes())
                {
                    p.write(b);
                }
            }
            Event::Resize(w, h) => {
                self.screen = Rect::new(0, 0, w, h);
                self.relayout();
                // A module's wording may follow the width (a narrow
                // terminal's shorter one): those without an interval only
                // re-render on a change of state, which a resize is now.
                self.render_state_modules();
            }
            Event::Mouse(m) => self.handle_mouse(m),
        }
    }

    /// The pane under a point, topmost first (the scratchpad and floats are drawn
    /// last), among the panes of the active workspace.
    /// A `ranma.mouse` bind for this event, if one matches: run it, with
    /// focus on the pane under the pointer first, and say so. A press or
    /// the wheel on a pane's text, its border, or the background; the bar
    /// and tab bars keep their own clicks.
    fn mouse_bind(&mut self, m: &MouseEvent) -> bool {
        use crate::mouse::{Event, Target};
        use crossterm::event::KeyModifiers as K;
        if self.config.mouse_binds.is_empty() || self.drag.is_some() {
            return false;
        }
        let (x, y) = (m.column, m.row);
        let event = match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let now = Instant::now();
                let double = self.bind_click.is_some_and(|(t, cx, cy)| {
                    now.duration_since(t) < self.double_click() && (cx, cy) == (x, y)
                });
                self.bind_click = (!double).then_some((now, x, y));
                if double { Event::Double } else { Event::Left }
            }
            MouseEventKind::Down(MouseButton::Middle) => Event::Middle,
            MouseEventKind::Down(MouseButton::Right) => Event::Right,
            MouseEventKind::ScrollUp => Event::WheelUp,
            MouseEventKind::ScrollDown => Event::WheelDown,
            _ => return false,
        };
        if self.bar_rect().is_some_and(|b| b.contains(x, y)) {
            return false;
        }
        let frame = self.frame();
        let (target, pane) = match self.pane_at(&frame, x, y) {
            Some(v) if v.inner.contains(x, y) && self.hosts_inner_ranma(v.id) => return false,
            Some(v) if v.inner.contains(x, y) => (Target::Pane, Some(v.id)),
            // A title row's button is its own: no bind hears a press there.
            Some(_) if self.on_button(&frame, x, y) => return false,
            Some(v) if crate::render::title_span(self, &v).is_some_and(|(row, ..)| row == y) => {
                (Target::Title, Some(v.id))
            }
            Some(v) => (Target::Border, Some(v.id)),
            None => (Target::Background, None),
        };
        let spec = |target| crate::mouse::Spec {
            ctrl: m.modifiers.contains(K::CONTROL),
            alt: m.modifiers.contains(K::ALT),
            shift: m.modifiers.contains(K::SHIFT),
            event,
            target,
        };
        let find = |target| {
            self.config
                .mouse_binds
                .iter()
                .find(|(s, _)| *s == spec(target))
                .map(|(_, a)| a.clone())
        };
        // The title row is the border's too: a border bind hears it when no
        // title bind does, as it did before there were title binds.
        let found = match target {
            Target::Title => find(Target::Title).or_else(|| find(Target::Border)),
            t => find(t),
        };
        let Some(action) = found else {
            return false;
        };
        if let Some(id) = pane {
            self.focus(id);
        }
        match action {
            BindAction::Builtin(a) => self.run_action(a),
            BindAction::Lua(key) => {
                if let Ok(f) = self.config.lua.registry_value::<Function>(&key) {
                    let ws = self.current;
                    self.call_lua(|lua| {
                        let t = lua.create_table()?;
                        t.set("pane", pane)?;
                        t.set("x", x)?;
                        t.set("y", y)?;
                        t.set("workspace", ws)?;
                        f.call::<()>(t)
                    });
                }
            }
            BindAction::Folder(_) => {}
        }
        self.dirty = true;
        true
    }

    fn pane_at(&self, frame: &Frame, x: u16, y: u16) -> Option<PaneView> {
        frame
            .views
            .iter()
            .rev()
            .find(|v| v.outer.contains(x, y) && self.active().contains(v.id))
            .copied()
    }

    /// Clicks on the bar and on tab bars work in any mode: they are ranma's own.
    /// Returns true when the click was one of those. A right click on a
    /// workspace opens its menu; everywhere else it is a click like any other.
    fn click_chrome(&mut self, frame: &Frame, x: u16, y: u16, right: bool) -> bool {
        // A peek is ranma's too: a click focuses it, scrolling it into view,
        // and the press reaches no program.
        if let Some(p) = frame.peeks.iter().find(|p| p.outer.contains(x, y)) {
            let id = p.id;
            self.active_mut().fullscreen = false;
            self.focus(id);
            self.relayout();
            return true;
        }
        if self.click_bar(x, y, right) {
            return true;
        }
        if let Some(tb) = frame.tab_bars.iter().find(|t| t.rect.contains(x, y)) {
            if let Some(p) = self
                .tab_faces(tb)
                .iter()
                .find(|f| x >= f.x0 && x < f.x1)
                .map(|f| f.id)
            {
                let p = &p;
                self.focus(*p);
                self.relayout();
            }
            return true;
        }
        false
    }

    /// A press on the bar, if it was one.
    fn click_bar(&mut self, x: u16, y: u16, right: bool) -> bool {
        if let Some(bar) = self.bar_rect()
            && bar.contains(x, y)
        {
            let target = self.bar_piece_at(x, y).and_then(|p| p.click);
            match target {
                Some(Click::Workspace(SCRATCHPAD)) => self.run_action(Action::ScratchpadToggle),
                Some(Click::Workspace(n)) if right => self.open_workspace_menu(n, x, y),
                Some(Click::Workspace(n)) => {
                    self.run_action(Action::Workspace(WorkspaceTarget::Index(n)))
                }
                Some(Click::SessionSwitcher) => self.open_session_switcher(),
                Some(Click::Update) => self.run_action(Action::Update),
                Some(Click::Panes) => self.run_action(Action::PaneSwitcher),
                Some(Click::Logs) => self.run_action(Action::Logs),
                Some(Click::InnerLogs) => match self.inner_action_bytes(&Action::Logs) {
                    Some(bytes) => {
                        if let Some(p) = self.focused().and_then(|f| self.panes.get(&f)) {
                            p.write(bytes);
                        }
                    }
                    None => self.run_action(Action::Logs),
                },
                Some(Click::Pane(id)) => {
                    self.active_mut().fullscreen = false;
                    self.focus(id);
                    self.relayout();
                }
                Some(Click::Nested {
                    holder,
                    depth,
                    path,
                }) => self.click_nested(holder, &path[..depth as usize]),
                Some(Click::InPane { pane, n }) => self.click_in_pane(pane, Some(n)),
                Some(Click::Module(i)) => {
                    if let Some(name) = self.module_at(i) {
                        self.click_module(&name);
                    }
                }
                Some(Click::OpenBar) => self.bar_action(crate::action::BarAction::Open),
                None => {}
            }
            return true;
        }
        false
    }

    fn handle_mouse(&mut self, m: MouseEvent) {
        if m.kind == MouseEventKind::Moved {
            self.leave_tooltip(m.column, m.row);
            self.track_hover(m.column, m.row);
            self.track_piece_hover(m.column, m.row);
            self.track_bar_hover(m.column, m.row);
        }
        // A click on a toast dismisses it, in any mode; it never reaches a pane.
        if let MouseEventKind::Down(_) = m.kind
            && let Some(id) = self
                .toast_layout()
                .iter()
                .find(|(_, r, _)| r.contains(m.column, m.row))
                .map(|(t, _, _)| t.id)
        {
            self.click_toast(id);
            // The pointer may be on the toast that moved up, or on none now.
            self.hold_toasts_at(m.column, m.row, Instant::now());
            return;
        }
        if matches!(m.kind, MouseEventKind::Down(_)) && self.press_flag(m.column, m.row) {
            return;
        }
        // An open side bar lies over borders and programs: what happens on
        // it is the bar's, and reaches neither.
        if self.drag.is_none()
            && self.bar_is_open()
            && self.bar_rect().is_some_and(|b| b.contains(m.column, m.row))
        {
            if let MouseEventKind::Down(b) = m.kind {
                self.click_bar(m.column, m.row, b == MouseButton::Right);
            }
            return;
        }
        let m = self.latched_press(m);
        // A mouse bind of the user's comes before ranma's own handling, in
        // every mode (see `mouse_bind`).
        if self.mouse_bind(&m) {
            return;
        }
        // Borders are ranma's in every mode: the top one moves, the others resize.
        let (x, y) = (m.column, m.row);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) if self.drag.is_none() => {
                let frame = self.frame();
                // A pane's label sits on its border: a click there goes where
                // the label says, and never starts a resize.
                if let Some((pane, n)) = self.nest_label_at(&frame, x, y) {
                    self.click_in_pane(pane, n);
                    return;
                }
                // A title row's button takes its press; the rest of the row
                // is still the drag below.
                if self.click_title_piece(&frame, x, y) {
                    return;
                }
                if let Some(hit) = self.border_hit(&frame, x, y) {
                    self.start_border_drag(hit, x, y);
                    return;
                }
            }
            MouseEventKind::Drag(_) if self.drag.is_some() => {
                self.update_drag(x, y);
                return;
            }
            MouseEventKind::Up(_) if self.drag.is_some() => {
                self.finish_drag();
                return;
            }
            _ => {}
        }
        match self.mode {
            // A user mode is WM mode underneath only for its keys: it is a way
            // of typing at the program (vi.lua's NORMAL), so the mouse stays as
            // it is outside WM mode -- selection, hover focus, the program's own
            // clicks -- rather than grabbing floats.
            Mode::Wm if self.user_mode.is_none() => self.handle_mouse_wm(m),
            // Copy mode handled its own mouse events before getting here.
            Mode::Wm | Mode::Normal | Mode::Copy => self.handle_mouse_normal(m),
        }
    }

    /// Outside WM mode: focus by click (or hover), and everything else goes to the
    /// program under the pointer, the way it would in a terminal of its own.
    fn handle_mouse_normal(&mut self, m: MouseEvent) {
        let (x, y) = (m.column, m.row);
        let frame = self.frame();
        if let MouseEventKind::Down(b) = m.kind
            && self.click_chrome(&frame, x, y, b == MouseButton::Right)
        {
            return;
        }
        let under = self.pane_at(&frame, x, y);
        if let MouseEventKind::Down(_) = m.kind
            && self.click_off_scratchpad(under)
        {
            return;
        }
        // A click with Ctrl or Alt in a pane's text is a `click` hook's when
        // there is one (open the path under it, say), and goes no further:
        // the program would act on it too.
        if let MouseEventKind::Down(button) = m.kind
            && m.modifiers.intersects(
                crossterm::event::KeyModifiers::CONTROL | crossterm::event::KeyModifiers::ALT,
            )
            && self.config.hooks.contains_key(&HookEvent::Click)
            && let Some(v) =
                under.filter(|v| v.inner.contains(x, y) && !self.hosts_inner_ranma(v.id))
        {
            let offset = self
                .panes
                .get(&v.id)
                .map_or(0, |p| p.term.lock().grid().display_offset() as i32);
            let line = i32::from(y - v.inner.y) - offset;
            let col = x - v.inner.x;
            let name = match button {
                MouseButton::Left => "left",
                MouseButton::Right => "right",
                MouseButton::Middle => "middle",
            };
            let mods = m.modifiers;
            self.emit(HookEvent::Click, |t| {
                t.set("pane", v.id)?;
                t.set("line", line)?;
                t.set("col", col)?;
                t.set("x", x)?;
                t.set("y", y)?;
                t.set("button", name)?;
                t.set(
                    "ctrl",
                    mods.contains(crossterm::event::KeyModifiers::CONTROL),
                )?;
                t.set("alt", mods.contains(crossterm::event::KeyModifiers::ALT))?;
                t.set(
                    "shift",
                    mods.contains(crossterm::event::KeyModifiers::SHIFT),
                )
            });
            return;
        }
        // A right press opens the pane's menu: on its border or title bar, or
        // in its text when its program does not use the mouse. A program that
        // asked for the mouse keeps its right clicks.
        if let MouseEventKind::Down(MouseButton::Right) = m.kind
            && let Some(v) = under
            && (!v.inner.contains(x, y)
                || self
                    .panes
                    .get(&v.id)
                    .is_some_and(|p| !p.modes().wants_mouse()))
        {
            self.clear_selection();
            self.open_pane_menu(v.id, x, y);
            return;
        }
        // A left press in the text of a pane whose program does not use the
        // mouse starts a selection; everything below is for the other cases.
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            self.clear_selection();
            if let Some(v) = under
                && v.inner.contains(x, y)
                && self
                    .panes
                    .get(&v.id)
                    .is_some_and(|p| !p.modes().wants_mouse())
            {
                if Some(v.id) != self.focused() {
                    self.focus(v.id);
                    self.relayout();
                }
                self.start_selection(v, x, y);
                return;
            }
        }
        match m.kind {
            MouseEventKind::Down(_) => {
                if let Some(v) = under
                    && Some(v.id) != self.focused()
                {
                    self.focus(v.id);
                    self.relayout();
                }
            }
            MouseEventKind::Moved if self.config.settings.mouse == config::MouseMode::Hover => {
                if let Some(v) = under
                    && Some(v.id) != self.focused()
                {
                    self.focus(v.id);
                    self.relayout();
                }
            }
            _ => {}
        }

        let scroll = match m.kind {
            MouseEventKind::ScrollUp => Some(self.wheel_lines()),
            MouseEventKind::ScrollDown => Some(-self.wheel_lines()),
            _ => None,
        };
        // The wheel goes to the pane under the pointer. A press goes to the
        // focused pane when it lands in its text, and captures the mouse: the
        // drags and the release that follow go to that pane even once the pointer
        // leaves it, and to no other. Motion with no button held goes to the
        // focused pane only while the pointer is over it. A press ranma kept (a
        // click in the bar) captures nothing, so its release reaches no program:
        // it used to land on the focused pane, clamped to its edge, and click
        // whatever was drawn on the row nearest the bar.
        let focused = || {
            let f = self.focused();
            frame.views.iter().find(|v| Some(v.id) == f).copied()
        };
        let view = |id| frame.views.iter().find(|v| v.id == id).copied();
        let target = match m.kind {
            MouseEventKind::ScrollUp
            | MouseEventKind::ScrollDown
            | MouseEventKind::ScrollLeft
            | MouseEventKind::ScrollRight => under,
            MouseEventKind::Down(_) => {
                let v = focused().filter(|v| v.inner.contains(x, y));
                self.mouse_capture = v.map(|v| v.id);
                v
            }
            MouseEventKind::Drag(_) => self.mouse_capture.and_then(view),
            MouseEventKind::Up(_) => self.mouse_capture.take().and_then(view),
            MouseEventKind::Moved => focused().filter(|v| v.inner.contains(x, y)),
        };
        let Some(v) = target else {
            return;
        };
        let Some(p) = self.panes.get(&v.id) else {
            return;
        };
        let modes = p.modes();
        if modes.wants_mouse() {
            let col = x.clamp(v.inner.x, v.inner.right().saturating_sub(1)) - v.inner.x;
            let row = y.clamp(v.inner.y, v.inner.bottom().saturating_sub(1)) - v.inner.y;
            if let Some(bytes) = input::encode_mouse(m.kind, m.modifiers, col, row, modes) {
                p.write(bytes);
                // A click in a ranma's text can be its `click` hook, whose
                // `ranma.open_here` or `download_here` asks this one (see
                // `open_here`).
                if matches!(m.kind, MouseEventKind::Down(_)) && p.hosts_ranma() {
                    self.passed_key = Some((v.id, Instant::now()));
                }
            }
        } else if let Some(lines) = scroll {
            if modes.alt_screen && modes.alternate_scroll {
                // A full-screen program without mouse support (less, man): the
                // wheel becomes arrow keys, as xterm does it.
                let key = KeyEvent::new(
                    if lines > 0 {
                        crossterm::event::KeyCode::Up
                    } else {
                        crossterm::event::KeyCode::Down
                    },
                    crossterm::event::KeyModifiers::NONE,
                );
                if let Some(bytes) = input::encode_key(&key, modes) {
                    p.write(bytes.repeat(lines.unsigned_abs() as usize));
                }
            } else if !modes.alt_screen {
                p.scroll(lines);
                self.dirty = true;
            }
        }
    }

    /// In WM mode: click to focus, drag a floating pane with the left button,
    /// resize it with the right.
    fn handle_mouse_wm(&mut self, m: MouseEvent) {
        let (x, y) = (m.column, m.row);
        // Drags and releases were handled with the borders, in handle_mouse.
        let MouseEventKind::Down(button) = m.kind else {
            return;
        };
        let frame = self.frame();
        if self.click_chrome(&frame, x, y, button == MouseButton::Right) {
            return;
        }
        let under = self.pane_at(&frame, x, y);
        if self.click_off_scratchpad(under) {
            return;
        }
        let Some(v) = under else {
            return;
        };
        self.focus(v.id);
        // In WM mode a float can be grabbed anywhere, not only by its border.
        if v.floating {
            self.drag = match button {
                MouseButton::Left => Some(Drag::Move {
                    id: v.id,
                    dx: x - v.outer.x,
                    dy: y - v.outer.y,
                }),
                MouseButton::Right => Some(Drag::Resize {
                    id: v.id,
                    start: v.outer,
                    grip: drag::Grip::nearest(v.outer, x, y),
                    x,
                    y,
                }),
                MouseButton::Middle => None,
            };
        }
        self.relayout();
    }

    /// A press on none of the scratchpad's panes hides it, the way a click
    /// outside a dropdown closes it. While it is shown only its panes take
    /// clicks, so the press would otherwise do nothing at all. The press is
    /// spent on hiding: it does not also click whatever was under it.
    fn click_off_scratchpad(&mut self, under: Option<PaneView>) -> bool {
        if !self.scratch_shown || under.is_some() {
            return false;
        }
        self.scratch_shown = false;
        self.relayout();
        true
    }

    /// Whether the host terminal should report the mouse: always, unless the
    /// config gives it to the host, in which case only in WM mode.
    pub fn wants_mouse(&self) -> bool {
        self.keyboard_due.is_none()
            && (self.mode != Mode::Normal
                || self.picker.is_some()
                || self.config.settings.mouse != config::MouseMode::Off)
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        // Typing means the keyboard is open: the mouse can come back.
        self.keyboard_due = None;
        let key = self.latched_key(key);
        let chord = input::chord_of(&key);
        let leader = self.config.settings.leader;

        let outer = self.config.settings.outer_leader;
        if self.mode == Mode::Normal {
            // The outer leader reaches this ranma, even past one inside, unless
            // the one inside is engaged (in WM mode, or deeper): then it is on
            // its way further down, and goes on.
            if chord == Some(outer) {
                if let Some(p) = self.focused_pane()
                    && self.passes_through()
                    && p.inner_engaged()
                {
                    if let Some(bytes) = input::encode_key(&key, p.modes()) {
                        p.write(bytes);
                    }
                    return;
                }
                self.enter_wm(outer);
                self.status = None;
                return;
            }
            // A ranma in the focused pane gets every other key, the leader and
            // global binds included: keys act on the innermost ranma.
            if self.passes_through() {
                if let Some(p) = self.focused_pane()
                    && let Some(bytes) = input::encode_key(&key, p.modes())
                {
                    p.write(bytes);
                }
                self.passed_key = self.focused().map(|id| (id, Instant::now()));
                return;
            }
            if chord == Some(leader) {
                self.enter_wm(leader);
                self.status = None;
                return;
            }
            if let Some(c) = chord
                && self.config.global_binds.contains_key(&c)
            {
                self.run_bind(c, true);
                return;
            }
            if self.enter_opens_pane(&key) {
                self.run_action(Action::NewPane);
                return;
            }
            if let Some(id) = self.focused().filter(|f| self.dead.contains_key(f)) {
                return self.dead_key(id, &key);
            }
            // Typing ends a mouse selection, as in any terminal.
            if self.selection_pane.is_some() {
                self.clear_selection();
            }
            self.typed(|modes| input::encode_key(&key, modes));
            return;
        }

        self.status = None;
        self.dirty = true;
        let hint_was_on = self.hint_on;
        // A key in WM mode puts the hint away, and a later pause brings it
        // back, after twice the wait: looking between deliberate presses
        // should not make it flash.
        self.hint_on = false;
        self.hint_due = self.hint_delay().map(|d| Instant::now() + d * 2);
        let Some(chord) = chord else {
            return;
        };
        if !self.folder.is_empty() && self.folder_key(chord, leader, hint_was_on) {
            return;
        }
        // In a mode of the user's, its own keys; Esc and Enter leave it, and
        // the leader goes back to WM mode's keys.
        if self.user_mode.is_some() && !self.wm_binds().contains_key(&chord) {
            let bare = chord.mods == crate::keys::Mods::default();
            if bare
                && matches!(
                    chord.key,
                    crate::keys::Key::Escape | crate::keys::Key::Return
                )
            {
                self.set_mode(Mode::Normal);
                return;
            }
            if chord == leader {
                self.leave_user_mode();
                return;
            }
            // The outer leader is what it is outside WM mode: WM mode, opened
            // by it. The branch below means "pressed twice", and would send it
            // to the program and drop the mode, which a user mode never asked.
            if chord == outer {
                self.enter_wm(outer);
                return;
            }
            // A key the mode leaves unbound is still the global bind's, and the
            // mode stays: a user mode adds keys over typing, it does not take
            // the always-on ones away. Plain WM mode still swallows them.
            if self.config.global_binds.contains_key(&chord) {
                self.run_bind(chord, true);
                return;
            }
            // And with `pass`, the program's: the mode lays its keys over the
            // program's instead of taking all of them.
            if self.user_mode_pass().lets(chord) {
                if self.selection_pane.is_some() {
                    self.clear_selection();
                }
                self.typed(|modes| input::encode_key(&key, modes));
                return;
            }
        }
        // The outer leader again, unbound: one level down, to the ranma inside.
        if chord == outer && !self.wm_binds().contains_key(&chord) {
            if let Some(p) = self.focused_pane()
                && let Some(bytes) = chord_bytes(outer, p.modes())
            {
                p.write(bytes);
            }
            self.set_mode(Mode::Normal);
            return;
        }
        if !self.wm_table().contains_key(&chord) && chord != leader {
            // Unbound keys are swallowed: WM mode is a mode, and typing into a pane
            // by accident while in it is worse than a dead key. A folder stays
            // open, its panel up.
            self.status = Some(format!("{chord} is not bound"));
            if !self.folder.is_empty() {
                self.hint_on = hint_was_on;
            }
            return;
        }
        // A folder's key opens it. Its panel replaces the one showing at
        // once; with none showing it waits for the usual first pause, so
        // keys typed quickly draw nothing.
        if self
            .wm_table()
            .get(&chord)
            .is_some_and(|b| b.folder().is_some())
        {
            self.folder.push(chord);
            self.hint_on = hint_was_on;
            self.hint_due = (!hint_was_on)
                .then_some(self.hint_delay())
                .flatten()
                .map(|d| Instant::now() + d);
            return;
        }
        // An explicit `exit` decides alone; unset, the action's default and
        // `wm_mode.sticky` do.
        let explicit = self.wm_table().get(&chord).and_then(|b| b.exit);
        let exits = if chord == leader && !self.wm_table().contains_key(&chord) {
            // The leader pressed again goes through to the program, tmux style.
            self.run_action(Action::SendLeader);
            true
        } else {
            self.run_bind(chord, false)
        };
        // A bind inside a folder closes it: a folder is a prefix, not a place.
        self.folder.clear();
        // Only from WM mode: the bind may have entered copy mode or opened a picker.
        let ends = explicit.unwrap_or(exits || !self.sticky_now());
        if ends && self.mode == Mode::Wm {
            self.set_mode(Mode::Normal);
        }
    }

    /// Enter on a workspace with nothing in it opens a shell there: the key
    /// would reach no program, and a terminal is what you came for. The
    /// keypad's Enter is CR, the same key, on terminals that send that (ranma
    /// never asks the host for application keypad mode), and LF on some, tmux
    /// among them, which arrives as Ctrl+J. With Ctrl or Alt otherwise it is
    /// somebody's chord.
    fn enter_opens_pane(&self, key: &KeyEvent) -> bool {
        use crossterm::event::{KeyCode, KeyModifiers};
        let line_feed = key.code == KeyCode::Char('j') && key.modifiers == KeyModifiers::CONTROL;
        let enter = key.code == KeyCode::Enter
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        self.focused().is_none() && (enter || line_feed)
    }

    /// Run the bind for `chord` from the WM or the global table. Returns whether
    /// the bind ends WM mode.
    fn run_bind(&mut self, chord: crate::keys::Chord, global: bool) -> bool {
        let table = if global {
            &self.config.global_binds
        } else {
            self.wm_table()
        };
        let Some(bind) = table.get(&chord) else {
            return false;
        };
        let exits = bind.exits_mode;
        match &bind.action {
            BindAction::Builtin(a) => {
                let a = a.clone();
                self.run_action(a);
            }
            BindAction::Lua(key) => match self.config.lua.registry_value::<Function>(key) {
                Ok(f) => {
                    self.call_lua(|_| f.call::<()>(()));
                }
                Err(_) => self.status = Some("lua: bind function is gone".into()),
            },
            // Opened by the key handler, never run.
            BindAction::Folder(_) => {}
        }
        exits
    }

    /// Input typed at the keyboard: to the focused pane, or, when it is marked
    /// for synchronized input, to every marked pane in the workspace, each
    /// encoded for the modes its own program asked for.
    fn typed(&self, encode: impl Fn(input::PaneModes) -> Option<Vec<u8>>) {
        for id in self.typing_targets() {
            if let Some(p) = self.panes.get(&id)
                && let Some(bytes) = encode(p.modes())
            {
                p.scroll_to_bottom();
                p.write(bytes);
            }
        }
    }

    /// Where typing goes: the focused pane, and with it every marked pane of
    /// the workspace when it is marked itself. Marks elsewhere stay out of it.
    fn typing_targets(&self) -> Vec<PaneId> {
        let Some(focused) = self.focused() else {
            return Vec::new();
        };
        if !self.synced.contains(&focused) {
            return vec![focused];
        }
        self.active()
            .panes()
            .into_iter()
            .filter(|p| self.synced.contains(p))
            .collect()
    }

    /// How many panes of the workspace shown are marked for synchronized input.
    pub fn synced_here(&self) -> usize {
        let ws = self.active();
        self.synced.iter().filter(|p| ws.contains(**p)).count()
    }

    /// For tests outside this module: mark a pane urgent, or synced.
    #[cfg(test)]
    pub(crate) fn set_states(&mut self, id: PaneId, urgent: bool, synced: bool) {
        if urgent {
            self.urgent_panes.insert(id);
        }
        if synced {
            self.synced.insert(id);
        }
    }

    /// It rang the bell (or went quiet) since it was last focused.
    pub fn is_urgent(&self, id: PaneId) -> bool {
        self.urgent_panes.contains(&id)
    }

    /// It fills its workspace (`fullscreen`).
    pub fn is_zoomed(&self, id: PaneId) -> bool {
        let Some(n) = self.locate(id) else {
            return false;
        };
        let ws = match n {
            SCRATCHPAD => &self.scratch,
            n => match self.workspaces.get(&n) {
                Some(ws) => ws,
                None => return false,
            },
        };
        ws.fullscreen && ws.focused == Some(id)
    }

    pub fn is_synced(&self, id: PaneId) -> bool {
        self.synced.contains(&id)
    }

    /// WM mode, opened by `chord` (the leader, or the outer leader): the hint
    /// is due after the configured pause.
    fn enter_wm(&mut self, chord: crate::keys::Chord) {
        self.leave_user_mode();
        self.set_mode(Mode::Wm);
        self.wm_chord = Some(chord);
        self.hint_due = self
            .config
            .settings
            .wm_mode_hint
            .map(|d| Instant::now() + d);
    }

    /// Whether the which-key hint is shown now: it is due and WM mode is on,
    /// with nothing else up that takes the keys or the eye.
    pub fn which_key_shown(&self) -> bool {
        self.hint_on
            && self.mode == Mode::Wm
            && self.picker.is_none()
            && self.copy.is_none()
            && self.hints.is_none()
            && self.numbers.is_none()
    }

    /// The chord the hint is titled with.
    pub fn wm_chord(&self) -> crate::keys::Chord {
        self.wm_chord.unwrap_or(self.config.settings.leader)
    }

    /// The keys WM mode looks up now: a user mode's while one is on.
    pub fn wm_binds(&self) -> &HashMap<crate::keys::Chord, config::Bind> {
        self.user_mode
            .as_ref()
            .and_then(|m| self.config.modes.get(m))
            .map_or(&self.config.binds, |m| &m.binds)
    }

    /// The keys WM mode looks up for the next key: the open folder's, else
    /// `wm_binds`.
    pub fn wm_table(&self) -> &HashMap<crate::keys::Chord, config::Bind> {
        config::folder_binds(self.wm_binds(), &self.folder).unwrap_or(self.wm_binds())
    }

    /// The folders open in WM mode, outermost first, by key.
    pub fn open_folder(&self) -> &[crate::keys::Chord] {
        &self.folder
    }

    /// The name of the innermost folder open.
    pub fn folder_name(&self) -> Option<&str> {
        let (last, outer) = self.folder.split_last()?;
        config::folder_binds(self.wm_binds(), outer)?
            .get(last)?
            .folder()
            .map(|f| f.name.as_str())
    }

    /// A key in an open folder that is not one of its binds' business:
    /// Backspace goes up a level, Esc and Enter leave WM mode, the leader
    /// goes back to the top level, and help (`?`) opens with the folder's
    /// keys at the head of the list. Returns whether it took the key.
    fn folder_key(
        &mut self,
        chord: crate::keys::Chord,
        leader: crate::keys::Chord,
        hint_was_on: bool,
    ) -> bool {
        use crate::keys::{Key, Mods};
        if self.wm_table().contains_key(&chord) {
            return false;
        }
        let bare = chord.mods == Mods::default();
        if bare && matches!(chord.key, Key::Escape | Key::Return) {
            self.set_mode(Mode::Normal);
        } else if bare && chord.key == Key::Backspace {
            self.folder.pop();
            self.hint_on = hint_was_on;
        } else if chord == leader {
            self.folder.clear();
            self.hint_on = hint_was_on;
        } else if self
            .wm_binds()
            .get(&chord)
            .is_some_and(|b| matches!(b.action, BindAction::Builtin(Action::Help)))
        {
            let prefix: Vec<String> = std::iter::once(self.config.settings.leader)
                .chain(self.folder.iter().copied())
                .map(|c| c.to_string())
                .collect();
            self.open_palette(crate::picker::PaletteMode::Help);
            if let Some(p) = self.picker.as_mut() {
                p.query.set(format!("?{} ", prefix.join(" ")));
            }
            self.set_mode(Mode::Normal);
        } else {
            return false;
        }
        true
    }

    /// Whether a bind leaves WM mode on: the user mode's `sticky`, else
    /// `wm_mode.sticky`.
    fn sticky_now(&self) -> bool {
        self.user_mode
            .as_ref()
            .and_then(|m| self.config.modes.get(m))
            .map_or(self.config.settings.wm_mode_sticky, |m| m.sticky)
    }

    /// The pause before the which-key hint shows, or `None` for never: the
    /// user mode's own `hint` while one is on, else `wm_mode.hint`.
    pub fn hint_delay(&self) -> Option<std::time::Duration> {
        self.user_mode
            .as_ref()
            .and_then(|m| self.config.modes.get(m))
            .and_then(|m| m.hint)
            .unwrap_or(self.config.settings.wm_mode_hint)
    }

    /// Where the which-key hint stands: the user mode's own `hint_at` while
    /// one is on, else `wm_mode.hint_at`.
    pub fn hint_at(&self) -> config::HintAt {
        self.user_mode
            .as_ref()
            .and_then(|m| self.config.modes.get(m))
            .and_then(|m| m.hint_at)
            .unwrap_or(self.config.settings.wm_mode_hint_at)
    }

    /// The label the bar's mode module shows for a user mode that is on.
    pub fn user_mode_label(&self) -> Option<&str> {
        let m = self.config.modes.get(self.user_mode.as_ref()?)?;
        Some(&m.label)
    }

    /// What the user mode on now does with keys it leaves unbound.
    fn user_mode_pass(&self) -> crate::config::ModePass {
        self.user_mode
            .as_ref()
            .and_then(|n| self.config.modes.get(n))
            .map(|m| m.pass)
            .unwrap_or_default()
    }

    /// The cursor shape the user mode on now asks for, if any.
    pub fn user_mode_cursor(&self) -> Option<CursorShape> {
        if self.mode != Mode::Wm {
            return None;
        }
        self.config.modes.get(self.user_mode.as_ref()?)?.cursor
    }

    /// `mode NAME`: WM mode with that mode's keys, after its `on_enter`.
    fn enter_user_mode(&mut self, name: &str) {
        let Some(mode) = self.config.modes.get(name) else {
            self.status = Some(format!("no mode called {name}"));
            return;
        };
        let enter = mode.on_enter.clone();
        self.leave_user_mode();
        self.exit_copy_mode();
        self.exit_hints();
        self.hide_pane_numbers();
        self.set_mode(Mode::Wm);
        self.user_mode = Some(name.to_string());
        // The mode's own pause, not the one WM mode started on the way in.
        self.hint_on = false;
        self.hint_due = self.hint_delay().map(|d| Instant::now() + d);
        if let Some(key) = enter
            && let Ok(f) = self.config.lua.registry_value::<Function>(&key)
        {
            self.call_lua(|_| f.call::<()>(()));
        }
        self.dirty = true;
    }

    /// Out of a user mode, into plain WM mode, after its `on_exit`.
    fn leave_user_mode(&mut self) {
        let Some(name) = self.user_mode.take() else {
            return;
        };
        if let Some(key) = self.config.modes.get(&name).and_then(|m| m.on_exit.clone())
            && let Ok(f) = self.config.lua.registry_value::<Function>(&key)
        {
            self.call_lua(|_| f.call::<()>(()));
        }
        self.dirty = true;
    }

    pub(super) fn set_mode(&mut self, mode: Mode) {
        self.folder.clear();
        if mode != Mode::Wm {
            self.hint_due = None;
            self.hint_on = false;
            self.leave_user_mode();
        }
        self.mode = mode;
        self.drag = None;
        self.dirty = true;
    }

    fn run_action(&mut self, action: Action) {
        let before = self.focused();
        self.run_action_inner(action);
        // Focus moving to a pane takes the keyboard there, past an open slot.
        if self.slot_open() && self.focused() != before {
            self.slot_keys = false;
        }
    }

    fn run_action_inner(&mut self, action: Action) {
        let focused = self.focused();
        let floating = focused.is_some_and(|f| self.active().is_floating(f));
        let area = self.workspace_area();
        if !floating && self.strip_action(&action) {
            return;
        }
        match action {
            // A float has the focus: the strip's own keys have nothing to act on.
            Action::ConsumeOrExpel(_)
            | Action::ColumnWidth(_)
            | Action::CenterColumn
            | Action::FocusColumn(_) => {}
            Action::NewPane => {
                if let Err(e) = self.open_pane(None) {
                    self.status = Some(format!("new pane failed: {e:#}"));
                }
            }
            Action::NewPaneAt(dir) => {
                if let Err(e) = self.open_pane_at(None, Some(dir), None) {
                    self.status = Some(format!("new pane failed: {e:#}"));
                }
            }
            Action::Exec(cmd) => {
                if let Err(e) = self.open_pane(Some(&cmd)) {
                    self.status = Some(format!("exec failed: {e:#}"));
                }
            }
            Action::ModuleClick(name) => {
                if self.config.modules.contains_key(&name) {
                    self.click_module(&name);
                } else {
                    self.status = Some(format!("module_click: no module {name}"));
                }
            }
            Action::ClosePane => {
                if let Some(id) = focused
                    && self.close_allowed(id)
                {
                    self.remember_closed(id);
                    self.close_pane(id);
                }
            }
            Action::ReopenPane => self.reopen_closed(None),
            Action::ClosedPanes => self.open_closed_picker(),
            Action::FocusCycle { forward } => self.focus_cycle(forward),
            Action::FocusLast => {
                let ws = self.active();
                match ws
                    .last_pane
                    .filter(|p| ws.contains(*p) && ws.focused != Some(*p))
                {
                    Some(p) => {
                        self.active_mut().fullscreen = false;
                        self.focus(p);
                        self.relayout();
                    }
                    None => self.status = Some("no last pane here".into()),
                }
            }
            // Monocle shows one tile: sideways is through the tabs.
            Action::Focus(dir @ (Dir::Left | Dir::Right))
                if self.layout_here() == Layout::Monocle && !self.scratch_shown =>
            {
                self.focus_cycle(dir == Dir::Right);
            }
            Action::Focus(dir) => {
                if let Some(id) = focused {
                    let rects = self.focus_rects();
                    let next = layout::neighbour(&rects, id, dir)
                        .or_else(|| nearest_by_centre(&rects, id, dir));
                    if let Some(n) = next {
                        self.active_mut().fullscreen = false;
                        self.focus(n);
                        self.relayout();
                    }
                }
            }
            Action::Move(dir) if floating => {
                let id = focused.unwrap();
                let (dx, dy): (i32, i32) = match dir {
                    Dir::Left => (-4, 0),
                    Dir::Right => (4, 0),
                    Dir::Up => (0, -2),
                    Dir::Down => (0, 2),
                };
                if let Some(r) = self.active_mut().float_rect_mut(id) {
                    *r = Rect::new(
                        (r.x as i32 + dx).max(0) as u16,
                        (r.y as i32 + dy).max(0) as u16,
                        r.w,
                        r.h,
                    )
                    .clamp_into(area);
                }
                self.relayout();
            }
            // On a workspace a Lua policy lays out, these are its messages.
            Action::Move(_)
            | Action::Resize(..)
            | Action::Equalize
            | Action::SwapMaster
            | Action::ToggleSplit
                if !floating && self.placement_message(&action.to_string()) => {}
            Action::Move(dir) => {
                if let Some(id) = focused
                    && let Some(n) = layout::neighbour(&self.focus_rects(), id, dir)
                    && self.active_mut().tree.swap(id, n)
                {
                    self.relayout();
                }
            }
            Action::Resize(dir, cells) if floating => {
                let id = focused.unwrap();
                if let Some(r) = self.active_mut().float_rect_mut(id) {
                    let (w, h) = match dir {
                        Dir::Right => (r.w.saturating_add(cells), r.h),
                        Dir::Left => (r.w.saturating_sub(cells).max(10), r.h),
                        Dir::Down => (r.w, r.h.saturating_add(cells)),
                        Dir::Up => (r.w, r.h.saturating_sub(cells).max(3)),
                    };
                    *r = Rect::new(r.x, r.y, w, h).clamp_into(area);
                }
                self.relayout();
            }
            Action::Resize(dir, cells) => {
                if let Some(id) = focused {
                    let area = if self.scratch_shown {
                        self.scratch_area()
                    } else {
                        area
                    };
                    let gap = self.config.theme.gaps.inner;
                    if self.active_mut().tree.resize(id, dir, cells, area, gap) {
                        self.relayout();
                    }
                }
            }
            Action::ToggleSplit => {
                if let Some(id) = focused
                    && self.active_mut().tree.toggle_split(id)
                {
                    self.relayout();
                }
            }
            Action::SyncToggle => {
                if let Some(id) = focused
                    && !self.synced.remove(&id)
                {
                    self.synced.insert(id);
                }
                self.dirty = true;
            }
            Action::SyncClear => {
                self.synced.clear();
                self.dirty = true;
            }
            Action::SwapMaster => {
                if let Some(id) = focused.filter(|_| !floating)
                    && let Some(m) = self.active().tree.master_partner(id)
                    && self.active_mut().tree.swap(id, m)
                {
                    self.relayout();
                }
            }
            Action::Equalize => {
                if self.active_mut().tree.equalize() {
                    self.relayout();
                }
            }
            Action::SelectLayout(p) => self.select_layout(p),
            Action::NextLayout => self.select_layout(Preset::after(self.active().preset)),
            Action::SaveLayout(Some(name)) => self.save_layout(&name),
            Action::SaveLayout(None) => self.open_save_layout_prompt(),
            Action::LoadLayout(Some(name)) => self.load_layout(&name),
            Action::LoadLayout(None) => self.open_layout_picker(),
            Action::WorkspaceLayout(None) => self.open_workspace_layout_picker(),
            Action::WorkspaceLayout(Some(pick)) => self.set_workspace_layout(pick),
            Action::Restore { run } => self.restore_last(run),
            Action::ToggleFloating => self.toggle_floating(),
            Action::FloatSize(pw, ph) => self.place_float(|r| r.resized_in(area, pw, ph)),
            Action::Snap(to) => self.place_float(|r| r.snapped(area, to)),
            Action::Detach => self.detach_requested = true,
            Action::ServerSwitcher => self.list_servers(),
            Action::Attach(name) => self.switch_requested = Some(name),
            Action::Profile(name) => self.use_profile(name.as_deref()),
            Action::Toolbar(name, show) => match self.config.show_toolbar(&name, show) {
                Ok(()) => self.relayout(),
                Err(e) => self.status = Some(e),
            },
            Action::Send(chord) => self.send_chord(chord),
            Action::Latch(l) => self.tap_latch(l),
            Action::PaneMenu => {
                if let Some(id) = focused {
                    self.open_pane_menu(id, 0, 0);
                    // No pointer: centred, or a sheet on a touch screen.
                    self.menu_at = None;
                }
            }
            Action::WorkspaceSwitcher => self.open_workspace_switcher(),
            Action::ChooseTheme => self.open_theme_picker(),
            Action::Update => {
                // Out of sight, with a toast saying how it goes (see `updating`).
                if let Some(by) = crate::update::PACKAGED {
                    self.status = Some(crate::update::packaged_message(by));
                    return;
                }
                self.start_update();
            }
            Action::CycleFloats => {
                if self.active_mut().cycle_floats().is_some() {
                    self.relayout();
                } else {
                    self.status = Some("no floating panes here".into());
                }
            }
            Action::ToggleGroup => {
                if let Some(id) = focused {
                    if floating {
                        self.status = Some("floating panes cannot be grouped".into());
                    } else if self.active_mut().tree.toggle_group(id) {
                        self.relayout();
                    }
                }
            }
            Action::GroupNext | Action::GroupPrev => {
                let forward = action == Action::GroupNext;
                if let Some(id) = focused
                    && let Some(next) = self.active_mut().tree.cycle_group(id, forward)
                {
                    self.focus(next);
                    self.relayout();
                }
            }
            Action::Fullscreen(set) => {
                if focused.is_some() && !self.scratch_shown {
                    let ws = self.active_mut();
                    let want = set.unwrap_or(!ws.fullscreen);
                    if want != ws.fullscreen {
                        ws.fullscreen = want;
                        self.relayout();
                    }
                }
            }
            Action::Workspace(t) => {
                let n = self.resolve(&t);
                self.switch_workspace(n);
                self.relayout();
            }
            Action::MoveToWorkspace(t) => {
                let n = self.resolve(&t);
                self.move_focused_to(n, true);
            }
            Action::MoveToWorkspaceSilent(t) => {
                let n = self.resolve(&t);
                self.move_focused_to(n, false);
            }
            Action::SwapWorkspace(t) => self.swap_workspace(&t),
            Action::MergeWorkspace(t) => self.merge_workspace(&t),
            Action::CloseWorkspace(t) => self.close_workspace(t.as_ref()),
            Action::ScratchpadToggle => {
                if self.scratch_shown {
                    self.scratch_shown = false;
                } else if self.scratch.is_empty() {
                    // An empty scratchpad summons a fresh shell: the point of the
                    // key is a quick terminal, not a message saying there is none.
                    self.scratch_shown = true;
                    if let Err(e) = self.open_pane(None) {
                        self.scratch_shown = false;
                        self.status = Some(format!("scratchpad failed: {e:#}"));
                    }
                } else {
                    self.scratch_shown = true;
                }
                self.relayout();
            }
            Action::MoveToScratchpad => {
                if self.scratch_shown {
                    self.status = Some("already in the scratchpad".into());
                } else {
                    self.move_focused_to(SCRATCHPAD, false);
                }
            }
            // From a key, the bind's own exit already leaves; from Lua this
            // is how a plugin does (it used to do nothing there).
            Action::ExitMode => {
                if self.mode != Mode::Normal {
                    self.set_mode(Mode::Normal);
                }
            }
            // A tap, unlike the key, has no "again goes to the program": the
            // second one leaves, since a toolbar button is a toggle.
            Action::Leader if self.mode == Mode::Wm => self.set_mode(Mode::Normal),
            Action::Leader => {
                self.exit_copy_mode();
                self.exit_hints();
                self.hide_pane_numbers();
                self.enter_wm(self.config.settings.leader);
            }
            Action::Keyboard => self.open_keyboard(),
            Action::ToolbarTarget(here) => {
                self.toolbar_here = here.unwrap_or(!self.toolbar_here);
                self.status = Some(
                    if self.toolbar_here {
                        "toolbar: acts here"
                    } else {
                        "toolbar: follows the focus"
                    }
                    .into(),
                );
            }
            Action::SendLeader => {
                let leader = self.config.settings.leader;
                if let Some(p) = self.focused_pane()
                    && let Some(bytes) = chord_bytes(leader, p.modes())
                {
                    p.write(bytes);
                }
            }
            Action::PasteImage => self.paste_image(),
            Action::ReloadConfig => self.reload_config(),
            Action::BackgroundShuffle => {
                self.background_seed = fresh_seed();
                self.dirty = true;
            }
            Action::Quit { now: true } => self.quit_on_purpose(),
            Action::Quit { now: false } => self.confirm_quit(),
            Action::PaneSwitcher => self.open_pane_switcher(),
            Action::Logs => self.open_logs(),
            Action::SessionSwitcher => self.open_session_switcher(),
            Action::Help => self.open_palette(crate::picker::PaletteMode::Help),
            Action::CommandPalette => self.open_palette(crate::picker::PaletteMode::Command),
            // With the slot open, settings or a plugin's screen, the key
            // moves the keyboard between it and the panes instead.
            Action::Settings if self.slot_open() => self.toggle_slot_keys(),
            Action::Settings => self.open_settings(),
            Action::ExportSettings(mode) => self.export_settings(mode),
            Action::CopyMode => self.enter_copy_mode(None),
            a @ (Action::CopyMove(_)
            | Action::CopyPage(_)
            | Action::CopySelect(_)
            | Action::CopyYank
            | Action::CopySearch { .. }
            | Action::CopyNext
            | Action::CopyPrev
            | Action::CopyExit) => self.copy_action(a),
            Action::Hints => self.enter_hints(),
            Action::DisplayPanes => self.show_pane_numbers(),
            Action::Bar(what) => self.bar_action(what),
            Action::Mode(name) => self.enter_user_mode(&name),
            Action::MonitorSilence(how) => self.monitor_silence(how),
            Action::ChooseBuffer => self.open_buffer_picker(),
            Action::PipePane(how) => self.pipe_pane(how),
            Action::PasteBuffer(n) => self.paste_buffer(n),
            Action::RespawnPane => {
                if let Some(id) = self.focused() {
                    self.respawn_dead(id);
                }
            }
            // Backward: the most recent match first, which is what searching
            // history usually wants.
            Action::Search => self.enter_copy_mode(Some(true)),
            Action::NewSession(name) => self.new_session(name.as_deref()),
            Action::Session(t) => match self.resolve_session(&t) {
                Some(i) => self.switch_session(i),
                None => self.status = Some(format!("no session `{t}`")),
            },
            Action::MoveWorkspaceToSession(None) => self.open_move_workspace(),
            // A name no session has makes one, as `ranma open --session` does.
            Action::MoveWorkspaceToSession(Some(t)) => match self.resolve_session(&t) {
                Some(i) => self.move_workspace_to_session(Some(i), None),
                None => self.move_workspace_to_session(None, Some(&t.to_string())),
            },
            Action::SessionAccent(c) => {
                self.sessions[self.active_session].accent = c;
                self.dirty = true;
            }
            Action::RenameSession(Some(name)) => self.rename_session(self.active_session, &name),
            Action::RenameSession(None) => self.open_rename_prompt(self.active_session),
            Action::RenameWorkspace(Some(name)) => self.rename_workspace(self.current, &name),
            Action::RenameWorkspace(None) => self.open_rename_workspace(),
            Action::UnnameWorkspace(n) => {
                let n = n.unwrap_or(self.current);
                if n != crate::app::SCRATCHPAD {
                    self.rename_workspace(n, "");
                    // An empty one off screen was kept only for its name.
                    self.tidy();
                }
            }
            Action::HideWorkspace(n, hide) => {
                let n = n.unwrap_or(self.current);
                if n != crate::app::SCRATCHPAD {
                    self.workspaces.entry(n).or_default().hidden = hide;
                    self.tidy();
                    self.dirty = true;
                }
            }
            Action::RenamePane(Some(name)) => {
                if let Some(id) = self.focused() {
                    self.rename_pane(id, &name);
                }
            }
            Action::RenamePane(None) => self.open_rename_pane(),
        }
    }

    /// Switch profiles (DESIGN.md, "A mobile view"): what the bar, layout and
    /// modules read changes, so the screen is laid out and drawn again.
    fn use_profile(&mut self, name: Option<&str>) {
        if self.config.profile.as_deref() == name {
            return;
        }
        if let Some(n) = name
            && !self.config.profiles.contains_key(n)
        {
            self.status = Some(self.config.unknown_profile(n));
            return;
        }
        // A profile with a setup, going or coming, changes what the
        // configuration is made of: it is loaded again, for the new one.
        if self.config.profile_reloads(self.config.profile.as_deref())
            || self.config.profile_reloads(name)
        {
            self.reload_for(name.map(str::to_string), true);
            return;
        }
        let previous = self.config.profile.clone();
        if let Err(e) = self.config.use_profile(name) {
            self.status = Some(e);
            return;
        }
        self.report_missing_roles();
        self.schedule_modules(Instant::now());
        self.relayout();
        self.render_state_modules();
        self.dirty = true;
        self.emit_profile_change(previous);
    }

    /// `profile_change`, with the profile now in use and the one before
    /// (either `nil` for none).
    fn emit_profile_change(&mut self, previous: Option<String>) {
        let profile = self.config.profile.clone();
        self.emit(HookEvent::ProfileChange, |t| {
            t.set("profile", profile)?;
            t.set("previous", previous)
        });
    }

    fn reload_config(&mut self) {
        self.reload_for(self.config.profile.clone(), false);
    }

    /// `ranma.hold_reload(name)`: the reloads a file change sets off wait
    /// until `release_reload(name)`, and come as one. A reload asked for
    /// (the action, a key) still goes at once.
    pub(super) fn hold_reload(&mut self, name: String) {
        self.reload_holds.insert(name, Instant::now());
    }

    pub(super) fn release_reload(&mut self, name: &str) {
        self.reload_holds.remove(name);
    }

    /// Whether a hold stands. One older than `RELOAD_HOLD_MAX` is let go
    /// with a word in the log: a plugin that forgot its release must not
    /// keep a config edit from ever loading.
    fn reload_held(&mut self, now: Instant) -> bool {
        let stale: Vec<String> = self
            .reload_holds
            .iter()
            .filter(|(_, at)| now.duration_since(**at) >= RELOAD_HOLD_MAX)
            .map(|(n, _)| n.clone())
            .collect();
        for n in stale {
            crate::journal::warn(format!(
                "reload: `{n}` held reloads for {} minutes without releasing them; letting go",
                RELOAD_HOLD_MAX.as_secs() / 60
            ));
            self.reload_holds.remove(&n);
        }
        !self.reload_holds.is_empty()
    }

    /// When the oldest hold runs out, while a reload waits on it.
    fn reload_hold_expiry(&self) -> Option<Instant> {
        if !self.reload_waiting {
            return None;
        }
        self.reload_holds
            .values()
            .min()
            .map(|at| *at + RELOAD_HOLD_MAX)
    }

    /// Load the configuration again, for `profile` (its setup runs in the
    /// load), and put it in use. `switching` is a profile switch that had to
    /// reload, which says so: what a reload drops (plugin screens, timers,
    /// badges) is then not a surprise.
    fn reload_for(&mut self, profile: Option<String>, switching: bool) {
        self.reload_at = None;
        // A reload can come from a timer, with no input event to trigger a frame;
        // either outcome puts a message in the bar that must be drawn now.
        self.dirty = true;
        #[cfg(test)]
        let loaded = match &self.reload_with {
            Some(f) => f(profile.as_deref()),
            None => config::load_as(config::config_dir().as_deref(), profile.as_deref()),
        };
        #[cfg(not(test))]
        let loaded = config::load_as(config::config_dir().as_deref(), profile.as_deref());
        match loaded {
            Ok(cfg) => {
                self.adopt_config(cfg, profile);
                crate::journal::info(match self.config.profile.as_deref() {
                    Some(p) => format!("config reloaded, profile {p}"),
                    None => "config reloaded".to_string(),
                });
                if switching {
                    let text = match self.config.profile.as_deref() {
                        Some(p) => format!("profile {p} (reloaded)"),
                        None => "no profile (reloaded)".to_string(),
                    };
                    self.toast(text, crate::toast::Level::Normal, None);
                }
            }
            // Keep running on the old config; a typo must never take the session down.
            Err(e) => {
                let msg = format!("{e:#}");
                crate::journal::error(format!("config error, kept the old one: {msg}"));
                self.error_status = Some(format!(
                    "config error, kept the old one: {}",
                    msg.lines().next().unwrap_or("")
                ));
                self.status = self.error_status.clone();
            }
        }
    }

    /// Run on a configuration just loaded in place of the one in use: what a
    /// reload keeps, what it starts over, and the hooks that hear of it.
    fn adopt_config(&mut self, mut cfg: Config, profile: Option<String>) {
        // `profile` is put in use, if the new config has it: the one in use
        // on a plain reload, the one switched to on a switch that reloads.
        let previous = self.config.profile.clone();
        if let Some(name) = profile.as_deref()
            && cfg.use_profile(Some(name)).is_err()
        {
            self.toast(
                format!("profile `{name}` is gone from the config; using none"),
                crate::toast::Level::Normal,
                None,
            );
        }
        // The bar lent to an inner ranma's went with the old configuration:
        // the new one is lent again on the next round, if still asked for.
        self.own_bar = None;
        self.inner_bar = None;
        let old = std::mem::replace(&mut self.config, cfg);
        if self.lua_depth > 0 {
            self.retired_lua.push(old.lua.clone());
        }
        drop(old);
        // The new configuration's hooks hear what is on screen.
        self.modules_shown.clear();
        // A plugin's screen holds functions of the Lua that just went:
        // it closes, without an on_close nobody is left to hear. The
        // plugin, loaded again, opens it again if it wants it open. One
        // opened with `keep` stays drawn, waiting for the new Lua to take
        // it back (see `screen`).
        self.keep_screens_over_reload();
        self.pending_screen = None;
        // A hold on reloads was the old Lua's.
        self.reload_holds.clear();
        self.reload_waiting = false;
        // The new theme's colours are its own; the outer's go over
        // them again, if the setting still asks for them.
        self.own_colors = None;
        self.adopt_colors();
        self.module_generation += 1;
        self.module_values.clear();
        self.piece_values.clear();
        // A changed scrollback or word_separators reaches the
        // panes already open; fewer buffers kept drops the oldest.
        self.buffers.truncate(self.config.settings.buffers_kept);
        let s = &self.config.settings;
        for p in self.panes.values() {
            p.set_options(s.scrollback_lines, &s.word_separators);
        }
        self.piece_hover = None;
        self.module_running.clear();
        self.schedule_modules(Instant::now());
        self.status = Some("config reloaded".into());
        if self.watcher.is_some() {
            self.watcher = watch_config(self.tx.clone(), &self.config.packages);
        }
        // A placement's state lived in the old Lua: policies start over.
        self.placement_state.clear();
        self.placement_shapes.clear();
        // The plugins that set them start over too; a rule's stay, as
        // rules are not run again on panes they matched.
        for list in self.badges.values_mut() {
            list.retain(|(o, _)| o == rules::RULES_OWNER);
        }
        self.badges.retain(|_, l| !l.is_empty());
        self.badge_owners.retain(|o| o == rules::RULES_OWNER);
        self.watches.clear();
        self.watch_pending.clear();
        // Their functions were the old Lua's.
        self.toast_clicks.clear();
        self.refresh_settings_panel();
        self.report_plugin_failures();
        self.relayout();
        self.render_state_modules();
        // Seeded quietly: a hook that is new with this config hears of
        // changes from now, not of every editor already open.
        self.alt_screens = self
            .panes
            .iter()
            .filter(|(_, p)| crate::panetext::alt_screen(&p.term.lock()))
            .map(|(id, _)| *id)
            .collect();
        self.emit(HookEvent::ConfigReload, |_| Ok(()));
        if self.config.profile != previous {
            self.emit_profile_change(previous);
        }
        self.start_hako();
    }

    // ---- Lua ---------------------------------------------------------------------

    fn snapshot(&self) -> config::StateSnapshot {
        config::StateSnapshot {
            session: self.session_name().to_string(),
            sessions: self.sessions.iter().map(|s| s.name.clone()).collect(),
            workspace: if self.scratch_shown {
                SCRATCHPAD
            } else {
                self.current
            },
            workspaces: self
                .workspaces
                .iter()
                .filter(|(_, w)| !w.is_empty())
                .map(|(n, _)| *n)
                .collect(),
            names: self
                .workspaces
                .iter()
                .filter_map(|(n, w)| w.name.clone().map(|name| (*n, name)))
                .collect(),
            modules: self.shown_modules().into_iter().collect(),
            hidden: self
                .workspaces
                .iter()
                .filter(|(_, w)| w.hidden)
                .map(|(n, _)| *n)
                .collect(),
            layouts: {
                let mut v: Vec<String> = self.config.layouts.keys().cloned().collect();
                v.sort();
                v
            },
            layouts_dir: self.layouts_dir.clone(),
            profile: self.config.profile.clone(),
            profiles: self.config.profile_entries.clone(),
            fullscreen: self.active().fullscreen,
            layout: self.layout_here().name(),
            own_layout: self.active().layout.is_some() && !self.config.profile_sets_layout(),
            focused: self.focused(),
            title: self.focused_title().unwrap_or("").to_string(),
            mode: match self.mode {
                Mode::Wm => "wm",
                Mode::Normal => "normal",
                Mode::Copy => "copy",
            },
            panes: self.panes.len(),
            client: self.client_facts(),
            kept_screen: self.kept_screen_name(),
        }
    }

    fn client_facts(&self) -> config::ClientFacts {
        config::ClientFacts {
            cols: self.screen.w,
            rows: self.screen.h,
            mobile: self.client_mobile,
            remote: self.client_remote,
            outer: self.client_outer,
            focused: self.host_focused,
        }
    }

    /// A terminal drives the screen now, at the size it already set: tell
    /// `init.lua`, which may switch profiles for it (DESIGN.md, "A mobile view").
    pub fn driven_by(&mut self, mobile: bool, remote: bool) {
        let previous = self.client_mobile;
        // What the last terminal held or pressed was its own.
        self.latches.release(true);
        self.pressed = None;
        self.keyboard_due = None;
        self.client_mobile = mobile;
        self.client_remote = remote;
        let facts = self.client_facts();
        let profile = self.config.profile.clone();
        self.emit(HookEvent::DriverChange, |t| {
            facts.fill(t)?;
            t.set("previous_mobile", previous)
        });
        // A sheet laid out for the other terminal's screen goes with it; within
        // one profile a picker stays open for whoever drives now.
        if self.config.profile != profile && self.picker.is_some() {
            self.close_picker();
        }
        self.dirty = true;
    }

    /// Run Lua with the runtime API live, then apply what it asked for.
    ///
    /// What it asked for can be a reload (a switch to a profile with a
    /// setup), and then `self.config.lua` is another Lua when this returns: a
    /// function or table got from the old one before must not be used again.
    fn call_lua<R>(&mut self, f: impl FnOnce(&Lua) -> mlua::Result<R>) -> Option<R> {
        if self.lua_depth == 0 {
            self.retired_lua.clear();
        }
        let rt = config::Runtime {
            state: self.snapshot(),
            panes: self.lua_panes(),
            ..Default::default()
        };
        self.config.lua.set_app_data(rt);
        let result = self
            .config
            .watchdog
            .run(config::CALL_BUDGET, || f(&self.config.lua));
        let rt = self
            .config
            .lua
            .remove_app_data::<config::Runtime>()
            .unwrap_or_default();
        if let Some(msg) = rt.notify {
            self.status = Some(msg);
        }
        for t in rt.toasts {
            let level = if t.urgent {
                crate::toast::Level::Urgent
            } else {
                crate::toast::Level::Normal
            };
            let timeout = t
                .timeout
                .map_or(self.config.settings.toast_timeout, Duration::from_secs_f64);
            // The icon's style by name, as a module's: a name the theme does
            // not have draws it normal, and the log says which.
            let icon = t.icon.map(|text| {
                let name = t.icon_style.as_deref().unwrap_or("accent");
                let style = crate::bar::Style::from_name_or_normal(
                    name,
                    &self.config.theme.roles,
                    "ranma.toast's icon",
                );
                crate::toast::Icon { text, style }
            });
            let id = self
                .toasts
                .push_rich(t.text, icon, t.detail, level, timeout, Instant::now());
            self.dirty = true;
            if let (Some(id), Some(f)) = (id, t.on_click) {
                // Only the shown toasts keep theirs: at most MAX_SHOWN.
                let toasts = &self.toasts;
                self.toast_clicks.retain(|id, _| toasts.contains(*id));
                self.toast_clicks.insert(id, f);
            }
        }
        let out = match result {
            Ok(v) => Some(v),
            Err(e) => {
                let msg = e.to_string();
                crate::journal::error(format!("lua: {msg}"));
                self.error_status = Some(format!("lua: {}", msg.lines().next().unwrap_or("")));
                self.status = self.error_status.clone();
                None
            }
        };
        if !rt.ops.is_empty() {
            if self.lua_depth >= MAX_LUA_DEPTH {
                self.status = Some("lua: actions nested too deep; stopped".into());
            } else {
                self.lua_depth += 1;
                for op in rt.ops {
                    match op {
                        config::Op::Action(a) => self.run_action(a),
                        config::Op::Pane(id, req) => {
                            if let Err(e) = self.pane_request(id, req) {
                                crate::journal::error(format!("lua: {e:#}"));
                                self.error_status = Some(format!("lua: {e}"));
                                self.status = self.error_status.clone();
                            }
                        }
                        config::Op::Spawn(id, mut spec) => {
                            spec.pane = self.focused();
                            self.config.jobs.start(id, spec, self.tx.clone())
                        }
                        config::Op::Kill(id) => self.config.jobs.kill(id),
                        config::Op::Picker(spec) => self.open_lua_picker(spec),
                        config::Op::Screen(spec) => self.open_plugin_screen(*spec),
                        config::Op::ScreenSet(id, up) => self.screen_update(id, *up),
                        config::Op::ScreenClose(id) => self.screen_close(id),
                        config::Op::Copy(text) => self.set_host_clipboard(&text, "lua", None),
                        config::Op::OpenHere(path) => self.open_here(path),
                        config::Op::HoldReload(name) => self.hold_reload(name),
                        config::Op::ReleaseReload(name) => self.release_reload(&name),
                        config::Op::DownloadHere(path) => self.download_here(path),
                        config::Op::RefreshModule(name) => {
                            if self.config.modules.contains_key(&name) {
                                self.run_module(&name);
                            } else {
                                self.status =
                                    Some(format!("ranma.refresh_module: no module `{name}`"));
                            }
                        }
                        config::Op::Unwatch(id) => self.unwatch(id),
                        config::Op::Open(spec) => {
                            if let Err(e) = self.open_spec(*spec) {
                                self.status = Some(format!("ranma.open: {e}"));
                            }
                        }
                        config::Op::Tooltip(spec) => {
                            self.plugin_bar_tip(None);
                            self.tooltip = spec.and_then(|t| {
                                let offset =
                                    self.panes.get(&t.pane)?.term.lock().grid().display_offset();
                                Some((t, offset))
                            });
                            self.dirty = true;
                        }
                        config::Op::BarTooltip(name, title, lines) => {
                            self.plugin_bar_tip(Some((name, title, lines)))
                        }
                        config::Op::Input(spec) => self.open_lua_input(spec),
                    }
                }
                self.lua_depth -= 1;
            }
        }
        self.dirty = true;
        out
    }

    fn workspace_of(&self, id: PaneId) -> Option<u8> {
        self.locate(id)
            .or_else(|| self.locate_hidden(id).map(|(_, n)| n))
    }

    fn label_of(&self, id: PaneId) -> String {
        self.panes
            .get(&id)
            .map(|p| p.label().to_string())
            .unwrap_or_default()
    }

    /// `screen_change` if the pane went onto the alternate screen or back.
    /// Looked at only while a hook listens, as it costs the terminal's lock.
    fn note_screen(&mut self, id: PaneId) {
        if !self.config.hooks.contains_key(&HookEvent::ScreenChange) {
            return;
        }
        let Some(p) = self.panes.get(&id) else {
            return;
        };
        let alt = crate::panetext::alt_screen(&p.term.lock());
        if alt == self.alt_screens.contains(&id) {
            return;
        }
        if alt {
            self.alt_screens.insert(id);
        } else {
            self.alt_screens.remove(&id);
        }
        let (workspace, visible) = (self.workspace_of(id), self.visible.contains(&id));
        self.emit(HookEvent::ScreenChange, |t| {
            t.set("pane", id)?;
            t.set("workspace", workspace)?;
            t.set("visible", visible)?;
            t.set("alt", alt)
        });
    }

    /// A pane printed. Tracked only for a `pane_idle` hook: a pane nobody
    /// is looking at otherwise sends one wakeup and then none until shown.
    fn note_activity(&mut self, id: PaneId) {
        if !self.config.hooks.contains_key(&HookEvent::PaneIdle) {
            return;
        }
        let now = Instant::now();
        self.activity
            .entry(id)
            .and_modify(|(_, last)| *last = now)
            .or_insert((now, now));
        if self.idle_due.is_none() {
            self.idle_due = Some(now + IDLE_REARM.min(self.config.settings.pane_idle));
        }
    }

    /// A pane printed out of sight: its workspace is marked, with
    /// `monitor_activity` on. A hidden pane wakes the loop once and then not
    /// again until drawn, so this costs nothing while it keeps printing.
    fn mark_activity(&mut self, id: PaneId, visible: bool) {
        if !self.config.settings.monitor_activity || visible {
            return;
        }
        match self.locate(id) {
            Some(SCRATCHPAD) => {}
            Some(n) if n == self.current => {}
            Some(n) => {
                if !self.ws_mut(n).activity {
                    self.ws_mut(n).activity = true;
                    self.dirty = true;
                }
            }
            None => {
                if let Some((si, n)) = self.locate_hidden(id)
                    && let Some(ws) = self.sessions[si].workspaces.get_mut(&n)
                {
                    ws.activity = true;
                }
            }
        }
    }

    /// A pane's program ended and the pane stays: how it ended goes at the
    /// bottom of what it printed, and whoever waits on it hears now, since
    /// the program is what they wait for.
    fn remain(&mut self, id: PaneId, status: std::process::ExitStatus) {
        use std::os::unix::process::ExitStatusExt;
        let how = match (status.code(), status.signal()) {
            (Some(c), _) => format!("exited {c}"),
            (None, Some(s)) => format!("killed by signal {s}"),
            (None, None) => "ended".to_string(),
        };
        if let Some(p) = self.panes.get(&id) {
            // Written into the emulator, not the PTY: nobody reads that now.
            let line = format!("\r\n\x1b[0m\x1b[7m [{how}] Enter runs it again, q closes \x1b[0m");
            let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
            parser.advance(&mut *p.term.lock(), line.as_bytes());
        }
        self.dead.insert(id, status.code());
        self.process_ended(id);
        self.dirty = true;
    }

    /// A key in a pane whose program ended: Enter runs it again, q closes
    /// it, and the rest go nowhere.
    fn dead_key(&mut self, id: PaneId, key: &KeyEvent) {
        use crossterm::event::{KeyCode, KeyModifiers};
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        match key.code {
            KeyCode::Enter => self.respawn_dead(id),
            KeyCode::Char('q') => self.close_pane(id),
            _ => {}
        }
    }

    /// `respawn_pane`: the pane's command again, where it first started. A
    /// pane still running is left alone, which is not tmux's `-k`: a key
    /// that kills what you are running is one press from a lost afternoon.
    fn respawn_dead(&mut self, id: PaneId) {
        if !self.dead.contains_key(&id) {
            self.status = Some("its program is still running".into());
            return;
        }
        let (command, cwd) = match self.panes.get(&id) {
            Some(p) => (p.command.clone(), p.start_cwd.clone()),
            None => return,
        };
        match self.respawn(id, command.as_deref(), cwd, &[]) {
            Ok(()) => self.relayout(),
            Err(e) => self.status = Some(e),
        }
    }

    /// `pipe_pane`: start or stop sending the focused pane's output. Bare,
    /// it toggles a log file; a command replaces whatever was there.
    fn pipe_pane(&mut self, how: Option<crate::action::PipeTarget>) {
        use crate::action::PipeTarget;
        use crate::pipe::Sink;
        let Some(id) = self.focused() else {
            return;
        };
        // A command that ended stopped the pipe on its own.
        if self.panes.get(&id).is_some_and(|p| !p.piping()) {
            self.pipes.remove(&id);
        }
        let sink = match how {
            Some(PipeTarget::Off) => None,
            None if self.pipes.contains_key(&id) => None,
            None => match crate::pipe::default_log(id) {
                Some(p) => Some(Sink::File(p)),
                None => {
                    self.status = Some("pipe_pane: no state directory for the log".into());
                    return;
                }
            },
            Some(PipeTarget::Command(c)) => Some(Sink::Command(c)),
        };
        let Some(p) = self.panes.get(&id) else {
            return;
        };
        let Some(sink) = sink else {
            p.pipe(None);
            self.status = Some(match self.pipes.remove(&id) {
                Some(s) => format!("stopped piping to {s}"),
                None => "not piping".into(),
            });
            return;
        };
        let cwd = p.cwd().or_else(|| p.start_cwd.clone());
        match crate::pipe::start(&sink, cwd.as_deref()) {
            Ok(tx) => {
                p.pipe(Some(tx));
                self.status = Some(format!("piping to {sink}"));
                self.pipes.insert(id, sink);
            }
            Err(e) => self.status = Some(format!("pipe_pane: {e:#}")),
        }
    }

    /// `monitor_silence`: start or stop watching the focused pane.
    fn monitor_silence(&mut self, how: Option<Option<u32>>) {
        let Some(id) = self.focused() else {
            return;
        };
        let quiet = match how {
            Some(Some(secs)) => Some(Duration::from_secs(secs as u64)),
            Some(None) => None,
            None if self.silence.contains_key(&id) => None,
            None => Some(self.config.settings.monitor_silence),
        };
        self.status = Some(match quiet {
            Some(q) => {
                self.silence.insert(id, (q, None));
                format!("watching for {}s of silence", q.as_secs())
            }
            None => {
                self.silence.remove(&id);
                "not watching for silence".to_string()
            }
        });
        self.dirty = true;
    }

    /// A watched pane printed: the quiet starts again from now.
    fn note_printed(&mut self, id: PaneId) {
        let Some((quiet, last)) = self.silence.get_mut(&id) else {
            return;
        };
        let now = Instant::now();
        *last = Some(now);
        let due = now + IDLE_REARM.min(*quiet);
        if self.silence_due.is_none_or(|d| d > due) {
            self.silence_due = Some(due);
        }
    }

    /// Watched panes quiet long enough are reported, once per burst: a
    /// toast, and their workspace marked urgent if it is not shown. Panes
    /// still printing out of sight are asked for their next wakeup, as
    /// `check_idle` does, or the first would be the last until drawn.
    fn check_silence(&mut self, now: Instant) {
        let quiet: Vec<PaneId> = self
            .silence
            .iter()
            .filter(|(_, (q, last))| last.is_some_and(|l| now.saturating_duration_since(l) >= *q))
            .map(|(id, _)| *id)
            .collect();
        for id in quiet {
            if let Some((_, last)) = self.silence.get_mut(&id) {
                *last = None;
            }
            let title = self.label_of(id);
            let place = match self.locate(id) {
                Some(SCRATCHPAD) => " (the scratchpad)".to_string(),
                Some(n) => format!(" (workspace {n})"),
                None => String::new(),
            };
            let what = if title.is_empty() {
                "a pane".to_string()
            } else {
                title
            };
            self.toast(
                format!("quiet: {what}{place}"),
                crate::toast::Level::Normal,
                None,
            );
            if self.focused() != Some(id) {
                self.urgent_panes.insert(id);
                self.dirty = true;
            }
            if !self.visible.contains(&id)
                && let Some(n) = self
                    .locate(id)
                    .filter(|n| *n != SCRATCHPAD && *n != self.current)
            {
                self.ws_mut(n).urgent = true;
                self.dirty = true;
            }
        }
        let printing: Vec<PaneId> = self
            .silence
            .iter()
            .filter(|(_, (_, last))| last.is_some())
            .map(|(id, _)| *id)
            .collect();
        for id in &printing {
            if !self.visible.contains(id)
                && let Some(p) = self.panes.get(id)
            {
                p.drawn();
            }
        }
        self.silence_due = self
            .silence
            .values()
            .filter_map(|(q, last)| last.map(|l| l + *q))
            .chain((!printing.is_empty()).then_some(now + IDLE_REARM))
            .min();
    }

    /// Panes quiet for `pane_idle` fire the hook and are forgotten. Panes
    /// still printing out of sight are asked for their next wakeup, at most
    /// once per [`IDLE_REARM`]: without it, a hidden pane's first wakeup is
    /// also its last until it is drawn.
    fn check_idle(&mut self, now: Instant) {
        let quiet = self.config.settings.pane_idle;
        let idle: Vec<(PaneId, Duration)> = self
            .activity
            .iter()
            .filter(|(_, (_, last))| now.saturating_duration_since(*last) >= quiet)
            .map(|(id, (first, last))| (*id, last.saturating_duration_since(*first)))
            .collect();
        for (id, busy) in idle {
            self.activity.remove(&id);
            if !self.panes.contains_key(&id) {
                continue;
            }
            let (workspace, title) = (self.workspace_of(id), self.label_of(id));
            let visible = self.visible.contains(&id);
            self.emit(HookEvent::PaneIdle, |t| {
                t.set("pane", id)?;
                t.set("workspace", workspace)?;
                t.set("visible", visible)?;
                t.set("title", title)?;
                t.set("busy", busy.as_secs_f64())
            });
        }
        self.activity.retain(|id, _| self.panes.contains_key(id));
        for id in self.activity.keys() {
            if !self.visible.contains(id)
                && let Some(p) = self.panes.get(id)
            {
                p.drawn();
            }
        }
        self.idle_due = self
            .activity
            .values()
            .map(|(_, last)| *last + quiet)
            .chain((!self.activity.is_empty()).then_some(now + IDLE_REARM))
            .min();
    }

    /// The shell in a pane is in `path`: `cwd_change` if that is news.
    fn saw_cwd(&mut self, id: PaneId, path: String, host: Option<String>) {
        if !self.config.hooks.contains_key(&HookEvent::CwdChange) {
            return;
        }
        let previous = self.cwds.insert(id, path.clone());
        if previous.as_deref() == Some(path.as_str()) {
            return;
        }
        let workspace = self.workspace_of(id);
        self.emit(HookEvent::CwdChange, |t| {
            t.set("pane", id)?;
            t.set("workspace", workspace)?;
            t.set("cwd", path)?;
            t.set("previous", previous)?;
            t.set("host", host)
        });
    }

    /// The pointer moved off the tooltip's anchor (the whole span, a wrapped
    /// link's second row too): the tooltip goes.
    fn leave_tooltip(&mut self, x: u16, y: u16) {
        let Some((t, _)) = &self.tooltip else {
            return;
        };
        let frame = self.frame();
        let on = frame
            .views
            .iter()
            .find(|v| v.id == t.pane)
            .is_some_and(|v| {
                if !v.inner.contains(x, y) {
                    return false;
                }
                let offset = self
                    .panes
                    .get(&v.id)
                    .map(|p| p.term.lock().grid().display_offset() as i32)
                    .unwrap_or(0);
                let w = v.inner.w.max(1) as i64;
                let at = |line: i32, col: usize| line as i64 * w + col as i64;
                let here = at(
                    i32::from(y - v.inner.y) - offset,
                    usize::from(x - v.inner.x),
                );
                let start = at(t.line, t.col);
                here >= start && here < start + t.span as i64
            });
        if !on {
            self.tooltip = None;
            self.dirty = true;
        }
    }

    /// The pointer moved: note the pane cell under it, and fire `hover` once it
    /// rests there. Nothing is tracked without a `hover` hook.
    fn track_hover(&mut self, x: u16, y: u16) {
        if !self.config.hooks.contains_key(&HookEvent::Hover) {
            return;
        }
        let frame = self.frame();
        let at = self
            .pane_at(&frame, x, y)
            .filter(|v| v.inner.contains(x, y) && !self.hosts_inner_ranma(v.id))
            .and_then(|v| {
                let offset = self.panes.get(&v.id)?.term.lock().grid().display_offset() as i32;
                let line = i32::from(y - v.inner.y) - offset;
                Some((v.id, line, x - v.inner.x, x, y))
            });
        let same_cell =
            |a: Option<(PaneId, i32, u16, u16, u16)>| a.map(|(p, l, c, _, _)| (p, l, c));
        if same_cell(at) != same_cell(self.hover_at) {
            self.hover_at = at;
            self.hover_due = at.map(|_| Instant::now() + HOVER_REST);
        }
    }

    fn send_hover(&mut self) {
        let same_cell =
            |a: Option<(PaneId, i32, u16, u16, u16)>| a.map(|(p, l, c, _, _)| (p, l, c));
        if same_cell(self.hover_at) == same_cell(self.hover_sent) {
            return;
        }
        self.hover_sent = self.hover_at;
        let Some((pane, line, col, x, y)) = self.hover_at else {
            return;
        };
        self.emit(HookEvent::Hover, |t| {
            t.set("pane", pane)?;
            t.set("line", line)?;
            t.set("col", col)?;
            t.set("x", x)?;
            t.set("y", y)
        });
    }

    /// `ranma.defer` and `ranma.every` timers that came due. A repeating
    /// timer whose function fails is stopped: at its rate, an error each
    /// tick would be all the bar ever said.
    fn run_lua_timers(&mut self, now: Instant) {
        for due in self.config.jobs.take_due(now) {
            let Ok(f) = self.config.lua.registry_value::<Function>(&due.f) else {
                continue;
            };
            if self.call_lua(|_| f.call::<()>(())).is_none() && due.repeating {
                self.config.jobs.cancel(due.id);
                let why = self.status.take().unwrap_or_default();
                self.status = Some(format!("{why} (timer {} stopped)", due.id));
            }
        }
    }

    /// What a spawned process did: its lines to `on_line`, one call for the
    /// batch, and its end to `on_exit`. A job from before a reload is
    /// unknown to this configuration, and dropped.
    fn job_event(&mut self, id: u64, event: crate::jobs::JobEvent) {
        use crate::jobs::JobEvent;
        // hako's clone is the core's own job, not a configuration's.
        if let (Some(HakoClone::Running { id: ours, .. }), JobEvent::Exit(exit)) =
            (&self.hako_clone, &event)
            && *ours == id
        {
            self.hako_cloned(exit);
            return;
        }
        match event {
            JobEvent::Lines(lines) => {
                let Some(key) = self.config.jobs.on_line(id) else {
                    return;
                };
                let Ok(f) = self.config.lua.registry_value::<Function>(&key) else {
                    return;
                };
                self.call_lua(|_| {
                    for line in lines {
                        f.call::<()>(line)?;
                    }
                    Ok(())
                });
            }
            JobEvent::Exit(exit) => {
                let Some(Some(key)) = self.config.jobs.finish(id) else {
                    return;
                };
                let Ok(f) = self.config.lua.registry_value::<Function>(&key) else {
                    return;
                };
                self.call_lua(|lua| {
                    let t = lua.create_table()?;
                    t.set("id", id)?;
                    t.set("code", exit.code)?;
                    t.set("signal", exit.signal)?;
                    t.set("stdout", exit.stdout)?;
                    t.set("stderr", exit.stderr)?;
                    t.set("error", exit.error)?;
                    f.call::<()>(t)
                });
            }
        }
    }

    /// Call every hook for `event` with a payload table filled in by `fill`.
    /// Ask the `before_close` hooks: one returning `false` keeps the pane.
    /// One that errors does not: a broken hook must not trap a pane.
    fn close_allowed(&mut self, id: PaneId) -> bool {
        let Some(keys) = self.config.hooks.get(&HookEvent::BeforeClose) else {
            return true;
        };
        let keys = keys.clone();
        let workspace = self.locate(id);
        let (title, program) = self.panes.get(&id).map_or((String::new(), None), |p| {
            (p.label().to_string(), p.program())
        });
        for k in keys {
            // Got one at a time: a hook before it may have reloaded, and the
            // rest of these went with the old Lua (see `emit`).
            let Ok(f) = self.config.lua.registry_value::<Function>(&k) else {
                continue;
            };
            let Ok(t) = self.config.lua.create_table() else {
                continue;
            };
            let filled = t
                .set("pane", id)
                .and_then(|()| t.set("workspace", workspace))
                .and_then(|()| t.set("title", title.clone()))
                .and_then(|()| t.set("program", program.clone()));
            if filled.is_err() {
                continue;
            }
            if let Some(Value::Boolean(false)) = self.call_lua(|_| f.call::<Value>(t)) {
                self.status
                    .get_or_insert_with(|| "a before_close hook kept the pane".into());
                return false;
            }
        }
        true
    }

    fn emit(&mut self, event: HookEvent, fill: impl FnOnce(&Table) -> mlua::Result<()>) {
        let Some(keys) = self.config.hooks.get(&event) else {
            return;
        };
        if keys.is_empty() {
            return;
        }
        let keys = keys.clone();
        let payload = match self.config.lua.create_table() {
            Ok(t) => t,
            Err(_) => return,
        };
        if fill(&payload).is_err() {
            return;
        }
        for k in keys {
            // Got one at a time, not all before the first runs: a hook can
            // reload (the phone's plugin switching profile), which replaces
            // the Lua the others and the payload belong to. A key of the old
            // Lua is refused by the new one, so they are passed over; the new
            // configuration hears `config_reload`.
            let Ok(f) = self.config.lua.registry_value::<Function>(&k) else {
                continue;
            };
            let p = payload.clone();
            self.call_lua(|_| f.call::<()>(p));
        }
    }

    // ---- bar modules ---------------------------------------------------------------

    /// Timed modules the bar shows are due now. One defined but not in the bar
    /// never ticks: idle means no wakeups, and nobody would see the result.
    fn schedule_modules(&mut self, now: Instant) {
        let shown: HashSet<&String> = self.config.bar.all().collect();
        self.module_due = self
            .config
            .modules
            .iter()
            .filter(|(name, m)| m.interval.is_some() && shown.contains(name))
            .map(|(name, _)| (name.clone(), now))
            .collect();
        self.schedule_pieces(now);
    }

    /// A bar message goes `STATUS_FOR` after it first showed. Messages are
    /// set in many places by assignment; noticing a new one here keeps them
    /// all on one clock without each having to start it.
    fn expire_status(&mut self, now: Instant) {
        self.status_without_a_bar();
        let Some(text) = &self.status else {
            self.status_seen = None;
            return;
        };
        match &self.status_seen {
            Some((seen, at)) if seen == text => {
                if now >= *at + STATUS_FOR {
                    self.status = None;
                    self.status_seen = None;
                    self.dirty = true;
                }
            }
            _ => self.status_seen = Some((text.clone(), now)),
        }
    }

    /// The next moment something needs doing without an event arriving.
    fn next_deadline(&self) -> Option<Instant> {
        self.module_due
            .values()
            .copied()
            .chain(self.piece_due.values().copied())
            .chain(self.reload_at)
            .chain(self.reload_hold_expiry())
            .chain(self.programs_due)
            .chain(self.snapshot_due)
            .chain(self.toasts.next_expiry())
            .chain(self.transfer_due)
            .chain(self.status_seen.as_ref().map(|(_, at)| *at + STATUS_FOR))
            .chain(self.hint_due)
            .chain(self.press_due())
            .chain(self.keyboard_due)
            .chain(self.config.jobs.next_due())
            .chain(self.idle_due)
            .chain(self.silence_due)
            .chain(self.hover_due)
            .chain(self.side_bar_deadline())
            .chain(self.screen_deadline())
            .chain(self.watch_due)
            .chain(self.update_due())
            .min()
    }

    pub fn toast(
        &mut self,
        text: impl Into<String>,
        level: crate::toast::Level,
        timeout: Option<Duration>,
    ) {
        self.toasts.push(
            text,
            level,
            timeout.unwrap_or(self.config.settings.toast_timeout),
            Instant::now(),
        );
        self.dirty = true;
    }

    /// Whether keys go straight to a ranma running in the focused pane.
    /// A ranma runs in this pane and is passed through to: the pointer in its
    /// text is the inner's, as keys are, so the outer's click and hover hooks
    /// and its mouse binds on pane text leave it alone. Otherwise a Ctrl+click
    /// over ssh is the outer's openpath's, looking for the path on the wrong
    /// machine, and never reaches the ranma that shows the path.
    pub fn hosts_inner_ranma(&self, id: PaneId) -> bool {
        self.config.settings.nested == config::NestedMode::Auto
            && self.panes.get(&id).is_some_and(|p| p.hosts_ranma())
    }

    pub fn passes_through(&self) -> bool {
        self.config.settings.nested == config::NestedMode::Auto
            && self.focused_pane().is_some_and(|p| p.hosts_ranma())
    }

    /// This ranma is in WM mode, or passes keys to an engaged ranma inside it:
    /// either way the outer leader should come down to here.
    fn engaged(&self) -> bool {
        self.mode == Mode::Wm
            || (self.passes_through() && self.focused_pane().is_some_and(|p| p.inner_engaged()))
    }

    /// Tell the terminal ranma runs in that it is ranma, through its title,
    /// followed by the focused pane's: a ranma around this one finds the marker
    /// and passes keys down; a plain terminal shows a useful window title.
    /// Something happened that may have changed what runs in a pane: read the
    /// programs now, or once `PROGRAMS_EVERY` has passed since the last read. A
    /// key (`follow_up`) also gets a read after that: the Enter that starts
    /// `ssh vps` arrives before ssh does. Only events call this, never the timer
    /// it sets, so it cannot keep itself awake.
    fn note_programs(&mut self, now: Instant, follow_up: bool) {
        // Numbers only needs no program names, unless a rule matches on
        // what runs in a pane or a border title shows its program or
        // directory: those are read here too (c514).
        let rules = self.config.rules.iter().any(crate::config::Rule::is_late);
        let (program, cwd) = self.border_facts_wanted();
        let needed = rules || program || cwd;
        if (self.config.workspaces_numbers_only && !needed) || self.programs_due.is_some() {
            return;
        }
        match self.programs_read {
            Some(t) if now < t + PROGRAMS_EVERY => self.programs_due = Some(t + PROGRAMS_EVERY),
            _ => {
                self.read_programs(now);
                if follow_up {
                    self.programs_due = Some(now + PROGRAMS_EVERY);
                }
            }
        }
    }

    /// Whether a border title, a tab or a title piece shows a pane's program
    /// and its directory: `(program, cwd)`. Only those are read for the
    /// border, and their need keeps the reading going even where the
    /// workspaces are labelled by number.
    fn border_facts_wanted(&self) -> (bool, bool) {
        // A pane's own title format can name them where the theme's does not.
        let fmt = &self.config.theme.border.title_format;
        let own = |v: &str| self.pane_looks.values().any(|(_, l)| l.uses(v));
        let tabs = &self.config.theme.tabs;
        // An icon is the program's: naming one reads the program.
        let piece = self
            .config
            .titlebar
            .as_ref()
            .is_some_and(|t| t.all().any(|n| n == "icon"));
        (
            ["program", "icon"]
                .iter()
                .any(|v| fmt.uses(v) || own(v) || tabs.uses(v))
                || piece,
            fmt.uses("cwd") || own("cwd") || tabs.uses("cwd"),
        )
    }

    fn read_programs(&mut self, now: Instant) {
        self.programs_due = None;
        self.programs_read = Some(now);
        let programs: HashMap<PaneId, String> = self
            .workspaces
            .values()
            .filter_map(|ws| ws.focused)
            // A pane holding a ranma is named on its border's label even
            // when another pane has the focus (see `nest_labels`).
            .chain(
                self.panes
                    .iter()
                    .filter(|(_, p)| p.hosts_ranma())
                    .map(|(id, _)| *id),
            )
            .filter_map(|id| Some((id, self.panes.get(&id)?.workspace_label()?)))
            .collect();
        if programs != self.programs {
            self.programs = programs;
            self.dirty = true;
            // An `ssh` starting or ending in the focused pane changes the host
            // the title names, whether or not its title changed.
            self.announce();
        }
        // Only what a border title asks for is read, and only for panes on screen.
        // Rules on what runs in a pane, before the border facts: a rule's
        // style may give a pane a title that names its program.
        self.apply_late_rules();
        let (program, cwd) = self.border_facts_wanted();
        let facts: HashMap<PaneId, (Option<String>, Option<String>)> = if program || cwd {
            let home = dirs::home_dir();
            self.visible
                .iter()
                .filter_map(|id| {
                    let p = self.panes.get(id)?;
                    Some((
                        *id,
                        (
                            p.program().filter(|_| program),
                            p.cwd()
                                .filter(|_| cwd)
                                .map(|c| crate::layouts::tilde(&c, home.as_deref())),
                        ),
                    ))
                })
                .collect()
        } else {
            HashMap::new()
        };
        if facts != self.pane_facts {
            self.pane_facts = facts;
            self.dirty = true;
        }
    }

    /// A pane's title as its border shows it: `border.title_format`, with
    /// what the pane is called, where it is in its workspace, and what the
    /// last read of /proc found running there.
    pub fn border_title(&self, id: PaneId) -> String {
        let Some(p) = self.panes.get(&id) else {
            return String::new();
        };
        let facts = self.pane_facts.get(&id);
        let fmt = self
            .pane_looks
            .get(&id)
            .and_then(|(_, l)| l.title_format.as_ref())
            .unwrap_or(&self.config.theme.border.title_format);
        fmt.render(|v| match v {
            "title" => Some(p.label().to_string()),
            "index" => {
                let ws = match self.locate(id)? {
                    SCRATCHPAD => &self.scratch,
                    n => self.workspaces.get(&n)?,
                };
                let at = ws.panes().iter().position(|q| *q == id)?;
                Some((at + 1).to_string())
            }
            "program" => facts.and_then(|f| f.0.clone()),
            "cwd" => facts.and_then(|f| f.1.clone()),
            "icon" => self
                .config
                .theme
                .icon(facts.and_then(|f| f.0.as_deref()))
                .map(str::to_string),
            _ => None,
        })
    }

    pub(super) fn announce(&mut self) {
        if self.config.settings.nested == config::NestedMode::Off {
            return;
        }
        let label: String = self
            .focused_title()
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        // The innermost host wins: a ranma in the focused pane (over SSH, say)
        // names where you are, so a terminal tab three levels out still says it.
        // Without one, an `ssh` running in the focused pane names where it went.
        let focused = self.focused().and_then(|f| self.panes.get(&f));
        let inner =
            focused.and_then(|p| p.inner_host().map(str::to_string).or_else(|| p.ssh_host()));
        let own = match self.config.settings.title_host {
            config::TitleHost::Always => Some(crate::pane::hostname()),
            config::TitleHost::Ssh if self.client_remote => Some(crate::pane::hostname()),
            _ => None,
        };
        let title = crate::pane::own_title(self.engaged(), inner.as_deref(), own, &label);
        if title != self.host_title {
            self.host_out
                .push(format!("\x1b]2;{title}\x07").into_bytes());
            self.host_title = title;
        }
    }

    /// The checker found commits this binary lacks: remind, ask, or nothing,
    /// per the `updates` setting (read now, so a reload since startup counts).
    fn update_found(&mut self, b: crate::update::Behind) {
        use crate::config::UpdateMode;
        let n = b.commits();
        let what = format!("{n} new commit{}", if n == 1 { "" } else { "s" });
        match self.config.settings.updates {
            UpdateMode::Off => return,
            // Asking takes the keyboard; if something else already has it
            // (a picker), remind instead of interrupting that.
            UpdateMode::Prompt if self.picker.is_none() => {
                self.picker = Some(crate::picker::Picker::question(
                    crate::picker::Kind::ConfirmUpdate,
                    "ranma update",
                    format!("{what}. Update now?   y or Enter updates · any other key cancels"),
                ));
            }
            _ => self.toast(
                format!("ranma: {what} · leader U updates"),
                crate::toast::Level::Normal,
                Some(Duration::from_secs(20)),
            ),
        }
        self.update_available = Some(b);
        self.dirty = true;
    }

    /// Where toasts go: in `toasts.position`'s corner, clear of the bar on
    /// whichever edge it is.
    /// Every pane told its size again: the driving terminal's cell size
    /// changed, and with it the pixels a pane reports.
    pub fn resend_pane_sizes(&self) {
        for pane in self.panes.values() {
            pane.resend_size();
        }
    }

    pub fn toast_layout(&self) -> Vec<(&crate::toast::Toast, Rect, Vec<crate::toast::Line>)> {
        use crate::chrome::Side;
        // The ranma around this one shows them, in its own stack.
        if self.toasts_forwarded() {
            return Vec::new();
        }
        let (top, bottom) = match self.bar_side() {
            Some(Side::Top) => (self.screen.y + 1, self.screen.bottom()),
            Some(Side::Bottom) => (self.screen.y, self.screen.bottom().saturating_sub(1)),
            _ => (self.screen.y, self.screen.bottom()),
        };
        self.toasts.layout_at(
            self.beside_bar(),
            (top, bottom),
            self.config.settings.toast_position,
        )
    }

    /// Toasts' time stops while the pointer is on one
    /// (`toasts.pause_on_hover`). Only the pointer moving there stops it: one
    /// left lying where toasts come up would keep them all. A terminal does
    /// not say when the pointer leaves its window, so the window losing focus
    /// (or changing size: another terminal's, maybe) and typing let it run
    /// again too, rather than keep a toast over what is being typed.
    fn hold_toasts(&mut self, ev: &Event, now: Instant) {
        match ev {
            Event::Mouse(m)
                if matches!(m.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)) =>
            {
                self.hold_toasts_at(m.column, m.row, now)
            }
            Event::Key(k) if k.kind == KeyEventKind::Release => {}
            Event::Key(_) | Event::Paste(_) | Event::FocusLost | Event::Resize(..) => {
                self.toasts.hold(false, now)
            }
            _ => {}
        }
    }

    fn hold_toasts_at(&mut self, x: u16, y: u16, now: Instant) {
        // Toasts are drawn under an open panel, which has the pointer there.
        let covered = self
            .slot_rect()
            .is_some_and(|(sx, sy, w, h)| x >= sx && x < sx + w && y >= sy && y < sy + h);
        let on = self.config.settings.toast_pause_on_hover
            && !covered
            && self.toast_layout().iter().any(|(_, r, _)| r.contains(x, y));
        self.toasts.hold(on, now);
    }

    fn run_timers(&mut self, now: Instant) {
        self.expire_press(now);
        self.expire_keyboard(now);
        self.run_lua_timers(now);
        self.screen_timers(now);
        self.look(now);
        if self.idle_due.is_some_and(|t| t <= now) {
            self.check_idle(now);
        }
        if self.silence_due.is_some_and(|t| t <= now) {
            self.check_silence(now);
        }
        if self.hover_due.is_some_and(|t| t <= now) {
            self.hover_due = None;
            self.send_hover();
        }
        self.side_bar_timers(now);
        if self.hint_due.is_some_and(|t| t <= now) {
            self.hint_due = None;
            self.hint_on = self.mode == Mode::Wm;
            self.dirty = true;
        }
        if self.programs_due.is_some_and(|t| t <= now) {
            self.read_programs(now);
        }
        if self.transfer_due.is_some_and(|t| t <= now) {
            self.transfer_tick(now);
        }
        if self.snapshot_due.is_some_and(|t| t <= now) {
            self.write_snapshot();
        }
        self.update_tick(now);
        if self.toasts.expire(now) {
            self.dirty = true;
        }
        self.expire_status(now);
        if self.reload_at.is_some_and(|t| t <= now) {
            // A plugin in the middle of something that changes its files
            // holds the reloads they would set off: one goes at the release.
            if self.reload_held(now) {
                self.reload_at = None;
                self.reload_waiting = true;
            } else {
                self.reload_config();
            }
        }
        if self.reload_waiting && !self.reload_held(now) {
            self.reload_waiting = false;
            self.reload_config();
        }
        let due: Vec<String> = self
            .module_due
            .iter()
            .filter(|(_, t)| **t <= now)
            .map(|(n, _)| n.clone())
            .collect();
        for name in due {
            let Some(iv) = self.config.modules.get(&name).and_then(|m| m.interval) else {
                continue;
            };
            self.module_due.insert(name.clone(), bar::next_due(now, iv));
            self.run_module(&name);
        }
        self.tick_pieces(now);
    }

    fn run_module(&mut self, name: &str) {
        let Some(m) = self.config.modules.get(name) else {
            return;
        };
        match &m.kind {
            ModuleKind::Exec {
                command, timeout, ..
            } => {
                // One run at a time: a slow command skips ticks instead of piling up.
                if self.module_running.insert(name.to_string()) {
                    bar::spawn_exec(
                        name.to_string(),
                        self.module_generation,
                        command.clone(),
                        *timeout,
                        self.tx.clone(),
                    );
                }
            }
            ModuleKind::Cpu { format } => {
                use crate::sysstat;
                let now = crate::os::read_cpu();
                let pct = self
                    .cpu_prev
                    .zip(now)
                    .and_then(|(a, b)| sysstat::cpu_percent(a, b));
                self.cpu_prev = now;
                let line = pct.map(|p| format!("{p}%"));
                // The first tick has nothing to compare with: show nothing yet.
                let seg = pct.map_or_else(Vec::new, |p| {
                    let text = bar::format_output(
                        Some(format.as_deref().unwrap_or("cpu %s")),
                        &format!("{p}%"),
                    );
                    vec![Piece::new(text, sys_style(p))]
                });
                self.set_rail_value(name, &seg, None, line.as_deref());
                self.set_module_value(name.to_string(), seg);
            }
            ModuleKind::Mem { format } => {
                use crate::sysstat;
                let mem = crate::os::read_mem();
                let line = mem.as_ref().map(|m| sysstat::gib(m.used_kib()));
                let seg = mem.map_or_else(Vec::new, |m| {
                    let text = bar::format_output(
                        Some(format.as_deref().unwrap_or("mem %s")),
                        &sysstat::gib(m.used_kib()),
                    );
                    vec![Piece::new(text, sys_style(m.used_percent()))]
                });
                self.set_rail_value(name, &seg, None, line.as_deref());
                self.set_module_value(name.to_string(), seg);
            }
            ModuleKind::Lua { render, fields } => {
                let Ok(f) = self.config.lua.registry_value::<Function>(render) else {
                    return;
                };
                let fields = fields.clone();
                let value = self.call_lua(|_| f.call::<Value>(()));
                let seg = match &value {
                    Some(v) => lua_segment(
                        v,
                        fields.as_ref(),
                        &self.config.theme.roles,
                        &format!("ranma.module(\"{name}\")"),
                    ),
                    // The error itself is in the log (`call_lua`).
                    None => vec![
                        Piece::new(format!("{name}: error"), Style::Urgent).on_click(Click::Logs),
                    ],
                };
                self.set_rail_value(name, &seg, value.as_ref(), None);
                self.set_module_value(name.to_string(), seg);
            }
        }
    }

    /// Lua modules without an interval re-render when observed state changes.
    pub(crate) fn render_state_modules(&mut self) {
        let names: Vec<String> = self
            .config
            .modules
            .iter()
            .filter(|(_, m)| m.interval.is_none() && matches!(m.kind, ModuleKind::Lua { .. }))
            .map(|(n, _)| n.clone())
            .collect();
        for n in names {
            self.run_module(&n);
        }
        self.run_title_pieces(None);
    }

    fn set_module_value(&mut self, name: String, seg: Segment) {
        if self.module_values.get(&name) != Some(&seg) {
            self.module_values.insert(name, seg);
            self.dirty = true;
        }
    }

    /// One module's current output: built-ins from state, others from the cache.
    fn segment(&self, name: &str) -> Segment {
        match name {
            "mode"
                if self.settings.is_some() && self.slot_has_keys() && self.mode == Mode::Normal =>
            {
                vec![Piece::new(" SET ", Style::Mode)]
            }
            "mode"
                if self.plugin_screen.is_some()
                    && self.slot_has_keys()
                    && self.mode == Mode::Normal =>
            {
                let chip = &self.plugin_screen.as_ref().expect("checked").screen.chip;
                vec![Piece::new(format!(" {chip} "), Style::Mode)]
            }
            "mode" => match self.mode {
                Mode::Wm => match self.user_mode_label() {
                    Some(l) => vec![Piece::new(format!(" {l} "), Style::Mode)],
                    None => vec![Piece::new(" WM ", Style::Mode)],
                },
                Mode::Copy => {
                    let searching = self
                        .copy
                        .as_ref()
                        .and_then(|c| c.search.as_ref())
                        .is_some_and(|s| s.editing);
                    let label = if searching { " SEARCH " } else { " COPY " };
                    vec![Piece::new(label, Style::Mode)]
                }
                // Keys are going to a ranma inside the focused pane. One that
                // draws no bar of its own says its mode here.
                Mode::Normal if self.hints.is_some() => vec![Piece::new(" LINK ", Style::Mode)],
                Mode::Normal if self.numbers.is_some() => vec![Piece::new(" PANE ", Style::Mode)],
                Mode::Normal if self.latches.any() => self
                    .latch_label()
                    .map(|l| vec![Piece::new(format!(" {l} "), Style::Mode)])
                    .unwrap_or_default(),
                Mode::Normal if self.passes_through() => {
                    // ⧉ stays (keys go inside); an inner mode follows it, so
                    // a bare ` WM ` is always this ranma's own.
                    let inner = self
                        .nested_path()
                        .iter()
                        .rev()
                        .find_map(|r| r.mode_chip())
                        .map(|m| Piece::new(format!(" {m} "), Style::Mode));
                    std::iter::once(Piece::new(bar::NESTED_SIGN, Style::Dim))
                        .chain(inner)
                        .collect()
                }
                Mode::Normal => Vec::new(),
            }
            .into_iter()
            // Typing into several panes at once is never something to forget.
            .chain(
                (self.synced_here() > 0)
                    .then(|| Piece::new(format!(" ⇉ sync {} ", self.synced_here()), Style::Urgent)),
            )
            .collect(),
            // Only once there is more than one: a lone "main" says nothing.
            "session" if self.session_count() > 1 => {
                vec![
                    Piece::new(self.session_name(), Style::Accent).on_click(Click::SessionSwitcher),
                ]
            }
            "session" => Vec::new(),
            // Where the config put messages (card c446); with `message` in
            // no side, they take the centre.
            "message" => self
                .status
                .clone()
                .or_else(|| {
                    self.nested_path()
                        .iter()
                        .rev()
                        .find_map(|r| r.status.clone())
                })
                .map(|m| vec![self.message_piece(m)])
                .unwrap_or_default(),
            "workspaces" => {
                let compact = self.chrome().compact_workspaces;
                let mut seg: Segment = self
                    .workspace_list()
                    .into_iter()
                    .flat_map(|(n, current, occupied, urgent, activity, name)| {
                        let style = if current && !self.scratch_shown {
                            Style::WsActive
                        } else if urgent {
                            Style::WsUrgent
                        } else if activity {
                            Style::WsActivity
                        } else if occupied {
                            Style::WsOccupied
                        } else {
                            Style::WsEmpty
                        };
                        // The number always shows: it is the key that gets you there.
                        // A short screen keeps only the current one's name.
                        let name = name.filter(|_| current || !compact);
                        let theme_bar = &self.config.theme.bar;
                        // By state: current, urgent, activity, then empty
                        // or occupied, each falling back to the plain one.
                        let fmt = if current {
                            &theme_bar.workspace_current_format
                        } else if urgent && let Some(f) = &theme_bar.workspace_urgent_format {
                            f
                        } else if activity && let Some(f) = &theme_bar.workspace_activity_format {
                            f
                        } else if !occupied && let Some(f) = &theme_bar.workspace_empty_format {
                            f
                        } else {
                            &theme_bar.workspace_format
                        };
                        let hovered = self.bar_hover == Some(BarHover::Workspace(n));
                        let label = fmt.render(|v| match v {
                            "n" => Some(n.to_string()),
                            "name" => name.clone(),
                            // The program its focused pane is named after.
                            "icon" => {
                                let program = self
                                    .workspaces
                                    .get(&n)
                                    .and_then(|w| w.focused)
                                    .and_then(|id| self.programs.get(&id));
                                self.config
                                    .theme
                                    .icon(program.map(String::as_str))
                                    .map(str::to_string)
                            }
                            _ => None,
                        });
                        // A holder drawn here is collapsed (nestbar draws the
                        // bar while one expands), so it gets its count too.
                        match name.and(self.holder_in_use(n)) {
                            Some(k) => vec![
                                Piece::new(label.trim_end().to_string(), style)
                                    .on_click(Click::Workspace(n)),
                                Piece::new(format!("[{k}] "), Style::Dim)
                                    .on_click(Click::Workspace(n)),
                            ],
                            None => vec![Piece {
                                hover: hovered,
                                ..Piece::new(label, style).on_click(Click::Workspace(n))
                            }],
                        }
                    })
                    .collect();
                let (has, shown) = self.scratch_state();
                if has {
                    let style = if shown {
                        Style::WsActive
                    } else {
                        Style::WsOccupied
                    };
                    // A ranma reached from the scratchpad: drawn here, it
                    // is collapsed, so `S` says how many are inside.
                    let at = Click::Workspace(SCRATCHPAD);
                    match self.scratch_in_use() {
                        Some(k) => {
                            seg.push(Piece::new(" S", style).on_click(at));
                            seg.push(Piece::new(format!("[{k}] "), Style::Dim).on_click(at));
                        }
                        None => seg.push(Piece::new(" S ", style).on_click(at)),
                    }
                }
                seg
            }
            // A ranma in the focused pane shows the title on its own pane's
            // border: here it would be the same words twice.
            "title"
                if !self.config.title_nested
                    && self.focused().is_some_and(|f| self.reports_from(f)) =>
            {
                Vec::new()
            }
            "title" => self
                .focused_title()
                .filter(|t| !t.is_empty())
                .map(|t| vec![Piece::new(t, Style::Normal)])
                .unwrap_or_default(),
            "panes" => vec![Piece::new(self.panes.len().to_string(), Style::Dim)],
            "pane_strip" => {
                // The innermost ranma on the focused path with two panes or
                // more: its bar is this one, so its panes are what focus is
                // among. Its chips focus the pane that holds it.
                let holder = self.focused();
                // A strip's chips are its columns, their ground the view.
                if crate::nestbar::strip_of(&self.nested_path()).is_none() && self.in_strip() {
                    return self.strip_chips();
                }
                let chips: Vec<(Option<PaneId>, String, bool)> =
                    match crate::nestbar::strip_of(&self.nested_path()) {
                        Some(inner) => inner
                            .iter()
                            .map(|c| (holder, c.label.clone(), c.focused))
                            .collect(),
                        None => self
                            .strip_panes()
                            .into_iter()
                            .map(|(id, label, focused)| (Some(id), label, focused))
                            .collect(),
                    };
                if chips.len() < 2 {
                    return Vec::new();
                }
                let mut seg = Vec::new();
                for (id, label, focused) in chips {
                    // Filled chips, a column apart, so each reads as one.
                    if !seg.is_empty() {
                        seg.push(Piece::new(" ", Style::Normal));
                    }
                    let style = if focused {
                        Style::TabActive
                    } else {
                        Style::TabInactive
                    };
                    let chip = Piece::new(format!(" {label} "), style);
                    seg.push(match id {
                        Some(id) => chip.on_click(Click::Pane(id)),
                        None => chip,
                    });
                }
                seg
            }
            bar::RULE => bar::rule(&self.config.separator_text, Style::Separator),
            "update" => match self.update_available {
                Some(b) => vec![
                    Piece::new(format!("⬆ {}", b.commits()), Style::Accent).on_click(Click::Update),
                ],
                None => Vec::new(),
            },
            _ => {
                let seg = self.module_value(name);
                match self
                    .module_clickable(name)
                    .then(|| self.module_index(name))
                    .flatten()
                {
                    Some(i) => seg
                        .into_iter()
                        // An error in it keeps its own: the log.
                        .map(|p| match p.click {
                            Some(Click::Logs) => p,
                            _ => p.on_click(Click::Module(i)),
                        })
                        .collect(),
                    None => seg,
                }
            }
        }
    }

    /// The pointer moved: a workspace (with `ws_hover_*` set) or a module
    /// (with a `hover_style`) under it looks so. Only a change costs a frame.
    fn track_bar_hover(&mut self, x: u16, y: u16) {
        let c = &self.config.theme.colors;
        let ws_hover = c.ws_hover_fg.is_some() || c.ws_hover_bg.is_some();
        if !ws_hover && self.config.module_hover_styles.is_empty() {
            return;
        }
        let at = self
            .bar_piece_at(x, y)
            .and_then(|p| match (p.click, &p.module) {
                (Some(Click::Workspace(n)), _) if ws_hover => Some(BarHover::Workspace(n)),
                (_, Some(m)) if self.config.module_hover_styles.contains_key(m) => {
                    Some(BarHover::Module(m.clone()))
                }
                _ => None,
            });
        if at != self.bar_hover {
            self.bar_hover = at;
            self.dirty = true;
        }
    }

    /// Plugins' modules that take a click, by name: `Click::Module` is a
    /// place in this list, which stays put until the config reloads.
    /// A module's place among all the modules, sorted by name: what
    /// `Click::Module` carries. It does not move while ranma runs (an error
    /// coming or going changes which take a click, not where they are), so
    /// a click resolves to the module that was drawn.
    pub(super) fn module_index(&self, name: &str) -> Option<u16> {
        let mut names: Vec<&String> = self.config.modules.keys().collect();
        names.sort();
        names.iter().position(|n| *n == name).map(|i| i as u16)
    }

    pub(super) fn module_at(&self, i: u16) -> Option<String> {
        let mut names: Vec<&String> = self.config.modules.keys().collect();
        names.sort();
        names.get(i as usize).map(|n| n.to_string())
    }

    /// A click on the module does something: its `on_click`, the log for
    /// one showing an error, or the module of a ranma inside that takes it.
    pub(super) fn module_clickable(&self, name: &str) -> bool {
        self.click_modules().iter().any(|m| m == name)
            || self.erred_modules().iter().any(|m| m == name)
            || self.module_click_bytes(name).is_some()
    }

    pub(super) fn click_modules(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .config
            .modules
            .iter()
            .filter(|(_, m)| m.on_click.is_some())
            .map(|(n, _)| n.clone())
            .collect();
        names.sort();
        names
    }

    /// The bar's pieces and where they go, for `cols` columns. A status message
    /// takes the centre while it is up.
    pub fn bar_pieces(&self, cols: u16) -> Vec<(u16, Piece)> {
        let chrome = self.chrome();
        let cols = cols.min(chrome.bar_room);
        let large = chrome.bar_size == crate::toolbar::Size::Large;
        // Chips a thumb can hit: padded to five columns and a column apart.
        let theme_bar = &self.config.theme.bar;
        // The large bar pads its chips itself (`bar::enlarge`), full height.
        let roles = &self.config.theme.roles;
        use crate::theme::{Join, Side, SideShape};
        let chips = |s: Segment, shape: &SideShape| {
            if large {
                s
            } else {
                bar::rounded(s, &shape.chip_left, &shape.chip_right)
            }
        };
        let wrap_in = |s: Segment, role: Option<crate::theme::RoleDef>, shape: &SideShape| {
            stand(s, role, shape, large)
        };
        let center_shape = theme_bar.shape(Side::Center);
        let wrap = |s: Segment| wrap_in(chips(s, &center_shape), None, &center_shape);
        let role_of = |n: &str| self.module_role(n);
        let fitted = |n: &String| self.fitted_segment(n, cols);
        let raw = |n: &String| {
            let s = fitted(n);
            if large && matches!(n.as_str(), "mode" | "workspaces" | "pane_strip") {
                bar::enlarge(s)
            } else {
                s
            }
        };
        let named = |n: &String, s: Segment| self.named_segment(n, s);
        // A `separator` module is a rule, not a pill: no caps, no padding,
        // no chips (card c499). The large bar keeps its column of air on
        // either side, as it keeps one between chips.
        let rule_text = &self.config.separator_text;
        let seg_in = |n: &String, shape: &SideShape| {
            if n == bar::RULE {
                return if large {
                    bar::rule(&format!(" {rule_text} "), Style::Separator)
                } else {
                    bar::rule(rule_text, Style::Separator)
                };
            }
            wrap_in(chips(named(n, raw(n)), shape), role_of(n), shape)
        };
        // A group: its modules in one pill, `bar.group_separator` between
        // them on its ground. The large bar keeps each module's own square
        // chip, and so the order without the grouping (B8).
        let group = |names: &[String], style: &Option<String>, shape: &SideShape| -> Vec<Segment> {
            if large {
                return names.iter().map(|n| seg_in(n, shape)).collect();
            }
            let role = match style.as_deref().and_then(|st| Style::from_name(st, roles)) {
                Some(Style::Role(r)) => Some(r),
                _ => None,
            };
            let sep = role.and_then(|r| r.separator);
            // A `separator` among them is drawn as the group's separator
            // is, and only between two that show (card c499).
            let members = bar::settle(
                names
                    .iter()
                    .map(|n| {
                        if n == bar::RULE {
                            bar::rule(rule_text, Style::GroupSep(sep))
                        } else {
                            chips(named(n, fitted(n)), shape)
                        }
                    })
                    .collect(),
            );
            let mut inner: Segment = Vec::new();
            let mut after_rule = false;
            for s in members {
                let rule = bar::is_rule(&s);
                if !inner.is_empty()
                    && !rule
                    && !after_rule
                    && !theme_bar.group_separator.is_empty()
                {
                    inner.push(Piece::new(
                        theme_bar.group_separator.clone(),
                        Style::GroupSep(sep),
                    ));
                }
                after_rule = rule;
                inner.extend(s);
            }
            vec![wrap_in(inner, role, shape)]
        };
        let ground_of = |s: &Segment| self.ground_of(s);
        // With arrows, a side is one run of abutting pills: the arrow
        // between two in their grounds, and one at the side's inner end.
        let arrows = |segs: Vec<Segment>, side: Side, glyph: &str| -> Vec<Segment> {
            let segs: Vec<Segment> = segs.into_iter().filter(|s| bar::width(s) > 0).collect();
            if segs.is_empty() {
                return segs;
            }
            let grounds: Vec<_> = segs.iter().map(&ground_of).collect();
            let mut out: Segment = Vec::new();
            for (i, mut s) in segs.into_iter().enumerate() {
                // A pill's blanks in the ground its arrows are drawn in: a
                // module that is one filled chip (the mode's ` NORMAL `) has
                // that chip's, not the module ground's, or a cell of another
                // colour sat between the chip and its arrow (card c474).
                if let Some(g) = grounds[i] {
                    for p in s.iter_mut().filter(|p| p.boxed && p.text.trim().is_empty()) {
                        p.ground = Some(g);
                    }
                }
                if side == Side::Right {
                    let to = if i == 0 { None } else { grounds[i - 1] };
                    out.push(Piece::new(glyph, Style::Arrow(grounds[i], to)));
                }
                out.extend(s);
                if side != Side::Right {
                    let to = grounds.get(i + 1).copied().flatten();
                    out.push(Piece::new(glyph, Style::Arrow(grounds[i], to)));
                }
            }
            vec![out]
        };
        // A side's entries, each with the priority it gives way at (card
        // c447): a module's own, a group's. None is never dropped.
        let entries_in = |entries: &[config::TitleEntry], which: Side| -> Vec<Entry> {
            let shape = theme_bar.shape(which);
            entries
                .iter()
                .flat_map(|e| match e {
                    // A rule has no priority: it goes with its neighbours
                    // (`bar::settle`), never on its own (card c499).
                    config::TitleEntry::Piece(n) => vec![(
                        seg_in(n, &shape),
                        self.config
                            .module_fits
                            .get(n)
                            .and_then(|f| f.priority)
                            .filter(|_| n != bar::RULE),
                    )],
                    config::TitleEntry::Group {
                        pieces,
                        style,
                        priority,
                    } => {
                        let segs = group(pieces, style, &shape);
                        // The large bar ungroups: each module gives way
                        // at its own priority, else the group's.
                        segs.into_iter()
                            .zip(pieces)
                            .map(|(s, n)| {
                                let own = large
                                    .then(|| {
                                        self.config.module_fits.get(n).and_then(|f| f.priority)
                                    })
                                    .flatten();
                                let given = own.or(*priority);
                                (s, given.filter(|_| n != bar::RULE))
                            })
                            .collect()
                    }
                })
                .collect()
        };
        let finish = |entries: &[Entry], which: Side| -> Vec<Segment> {
            let shape = theme_bar.shape(which);
            // Rules only between modules that show, before the pills are
            // joined (card c499).
            let segs = bar::settle(entries.iter().map(|(s, _)| s.clone()).collect());
            if shape.join == Join::Arrows && !large {
                arrows(segs, which, &shape.arrow)
            } else {
                segs
            }
        };
        let bar = &self.config.bar;
        let status = self.bar_message();
        // A message takes the centre, unless the config put `message`
        // somewhere: then it shows there and the centre stays.
        let placed = bar.all().any(|n| n == "message");
        let center_entries: Vec<Entry> = match &status {
            Some(msg) if !placed => {
                vec![(wrap(vec![self.message_piece(msg.clone())]), None)]
            }
            _ => entries_in(&bar.center, Side::Center),
        };
        let right_entries = entries_in(&bar.right, Side::Right);
        // Chips a column apart, whatever the theme's separator: the large
        // bar's spacing is the design's (the handoff's section 06).
        let sep = if large {
            " "
        } else {
            self.config.theme.bar.separator.as_str()
        };
        // The workspaces module, with the workspaces of the ranmas inside
        // them (see `nestbar`), when there are any to show: on whichever
        // side the bar puts it (card c468). A message in the centre's place
        // takes the centre's workspaces with it, as it takes the rest.
        let message_centre = status.is_some() && !placed;
        let ws = config::TitleEntry::Piece("workspaces".into());
        let ws_at = [&bar.left, &bar.center, &bar.right]
            .iter()
            .enumerate()
            .filter(|(i, _)| !(*i == 1 && message_centre))
            .find_map(|(i, side)| side.iter().position(|e| *e == ws).map(|at| (i, at)));
        if self.config.workspaces_nested != config::NestedWorkspaces::Off
            && let Some((ws_side, at)) = ws_at
        {
            let set = self.own_report();
            let expand_all = self.config.workspaces_nested == config::NestedWorkspaces::All;
            if crate::nestbar::expands(&set, expand_all) {
                // The expanded workspaces in the workspaces module's place,
                // as the module itself stands: its side's shape, its role,
                // that side's arrows across it (card c458).
                let which = [Side::Left, Side::Center, Side::Right][ws_side];
                let shape = theme_bar.shape(which);
                let ws_name = "workspaces".to_string();
                let expansion = |ws: Segment| -> Segment {
                    wrap_in(
                        chips(named(&ws_name, ws), &shape),
                        role_of("workspaces"),
                        &shape,
                    )
                };
                let is_ws =
                    |s: &Segment| s.iter().any(|p| p.module.as_deref() == Some("workspaces"));
                // Modules go by priority before the workspaces lose their
                // names: measured with the workspaces at their fullest.
                // They are never dropped themselves.
                let formats = self
                    .config
                    .workspaces_nested_theme
                    .then(|| crate::nestbar::WsFormats::of(&self.config.theme.bar));
                let fullest = crate::nestbar::ladder(expand_all)
                    .first()
                    .map(|o| crate::nestbar::pieces_in(&set, 0, true, o, &[], formats.as_ref()))
                    .unwrap_or_default();
                let decl = [&bar.left, &bar.center, &bar.right][ws_side];
                let mut own = entries_in(&decl[..at], which);
                own.push((expansion(fullest), None));
                own.extend(entries_in(&decl[at + 1..], which));
                let mut sides = [
                    entries_in(&bar.left, Side::Left),
                    center_entries,
                    right_entries,
                ];
                sides[ws_side] = own;
                drop_by_priority(&mut sides, cols as usize, |entries, i| {
                    let which = [Side::Left, Side::Center, Side::Right][i];
                    bar::joined_width(&finish(entries, which), sep)
                });
                let build = |ws: Segment| -> [Vec<Segment>; 3] {
                    let ws = expansion(ws);
                    let mut out: [Vec<Segment>; 3] = Default::default();
                    for (i, side) in sides.iter().enumerate() {
                        let entries: Vec<Entry> = side
                            .iter()
                            .map(|(s, p)| {
                                if i == ws_side && is_ws(s) {
                                    (ws.clone(), *p)
                                } else {
                                    (s.clone(), *p)
                                }
                            })
                            .collect();
                        out[i] = finish(&entries, [Side::Left, Side::Center, Side::Right][i]);
                    }
                    out
                };
                return crate::nestbar::fit_nested(
                    &build,
                    &set,
                    sep,
                    cols,
                    expand_all,
                    // A message is never left out, nor the workspaces in
                    // the centre; the title may be.
                    if status.is_some() || ws_side == 1 {
                        0
                    } else {
                        crate::nestbar::TITLE_FLOOR
                    },
                    bar.center_min as usize,
                    formats.as_ref(),
                    ws_side == 1,
                );
            }
        }
        let left_entries = entries_in(&bar.left, Side::Left);
        let in_bar = chrome.strip == crate::chrome::Strip::InBar;
        // Left-aligned, as the strip's own row draws them, not centred.
        let strip_chips = in_bar.then(|| wrap(self.segment("pane_strip")));
        // The folded strip goes after the left side (below), and takes its
        // room there.
        let strip_room = match &strip_chips {
            Some(chips) if !large && bar::width(chips) > 0 => {
                use unicode_width::UnicodeWidthStr;
                bar::width(chips) + sep.width()
            }
            _ => 0,
        };
        // While the bar does not fit, the lowest priority goes whole, across
        // the three sides (card c447); what has none is only ever cut.
        let mut sides = [left_entries, center_entries, right_entries];
        drop_by_priority(&mut sides, cols as usize, |entries, i| {
            let which = [Side::Left, Side::Center, Side::Right][i];
            let w = bar::joined_width(&finish(entries, which), sep);
            if i == 0 { w + strip_room } else { w }
        });
        let [left_entries, center_entries, right_entries] = sides;
        let mut left = finish(&left_entries, Side::Left);
        let center = finish(&center_entries, Side::Center);
        let mut right = finish(&right_entries, Side::Right);
        // The monocle strip folded into the bar (see `chrome`): its chips after
        // the workspaces where they fit, else one `2/4 nvim` chip at the end.
        if let Some(chips) = strip_chips {
            let mut with = left.clone();
            with.push(chips.clone());
            let width = |segs: &[Segment]| -> usize {
                segs.iter()
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        use unicode_width::UnicodeWidthStr;
                        s.iter().map(|p| p.text.width()).sum::<usize>() + sep.width()
                    })
                    .sum()
            };
            let used = width(&with) + width(&right) + width(&center);
            if !large {
                left = with;
            } else if used <= cols as usize {
                left.push(bar::stretch(chips, cols as usize - used));
            } else if let Some(chip) = self.strip_count() {
                right.push(vec![
                    Piece::new(chip, Style::TabActive).on_click(Click::Panes),
                ]);
            }
        }
        bar::fit_keep(
            &left,
            &center,
            &right,
            sep,
            cols,
            0,
            bar.center_min as usize,
        )
    }

    /// The message up: this ranma's, else one from a nested ranma that draws
    /// no bar of its own, the deepest first.
    fn bar_message(&self) -> Option<String> {
        self.status.clone().or_else(|| {
            self.nested_path()
                .iter()
                .rev()
                .find_map(|r| r.status.clone())
        })
    }

    fn role_named(&self, style: &str) -> Option<crate::theme::RoleDef> {
        match Style::from_name(style, &self.config.theme.roles) {
            Some(Style::Role(r)) => Some(r),
            _ => None,
        }
    }

    /// A pill's ground, for the arrows on either side of it: a module that
    /// is one filled chip (the mode's ` WM `) is that chip's (B2).
    fn ground_of(&self, s: &Segment) -> Option<crate::theme::Color> {
        let colors = self.colors();
        // A rule stands on the bar's own ground: the run of pills
        // breaks there, an arrow onto the bar before it and one off it
        // after (card c499).
        if bar::is_rule(s) {
            return None;
        }
        let shown: Vec<&Piece> = s.iter().filter(|p| !p.text.trim().is_empty()).collect();
        if let [p] = shown.as_slice() {
            let chip = match p.style {
                Style::Mode => Some(colors.mode_bg),
                Style::WsActive => Some(colors.ws_active_bg),
                Style::TabActive => Some(colors.tab_active_bg),
                Style::TabInactive => Some(colors.tab_inactive_bg),
                _ => None,
            };
            if chip.is_some() {
                return chip;
            }
        }
        s.iter().find_map(|p| p.ground).or(colors.module_bg)
    }

    /// The role a module stands on (`ranma.module(name, { style })`).
    fn module_role(&self, name: &str) -> Option<crate::theme::RoleDef> {
        self.role_named(self.config.module_styles.get(name)?)
    }

    /// A module's text held to `min_width` / `max_width` (card c447), a
    /// share being of `cols`.
    fn fitted_segment(&self, name: &str, cols: u16) -> Segment {
        let s = self.segment(name);
        match self.config.module_fits.get(name) {
            Some(f) if f.min_width.is_some() || f.max_width.is_some() => bar::sized(
                s,
                f.min_width.map(|w| w.cells(cols)),
                f.max_width.map(|w| w.cells(cols)),
            ),
            _ => s,
        }
    }

    /// Its module's name on every piece, for hover; under the pointer, a
    /// module with a `hover_style` takes that role.
    fn named_segment(&self, name: &str, s: Segment) -> Segment {
        let hover = (self.bar_hover == Some(BarHover::Module(name.to_string())))
            .then(|| self.config.module_hover_styles.get(name))
            .flatten()
            .and_then(|st| Style::from_name(st, &self.config.theme.roles));
        s.into_iter()
            .map(|mut p| {
                p.module = Some(name.to_string());
                if let Some(h) = hover
                    && !p.text.trim().is_empty()
                {
                    p.style = h;
                }
                p
            })
            .collect()
    }

    /// A bar message; one an error put there opens the log when clicked:
    /// this ranma's, or, for a message a ranma inside reported as an
    /// error's, that ranma's own, inside its pane.
    fn message_piece(&self, msg: String) -> Piece {
        let own = self.status.as_deref() == Some(msg.as_str());
        let click = if own {
            (self.error_status.as_deref() == Some(msg.as_str())).then_some(Click::Logs)
        } else {
            self.nested_path()
                .iter()
                .rev()
                .find(|r| r.status.as_deref() == Some(msg.as_str()))
                .filter(|r| r.status_error)
                .map(|_| Click::InnerLogs)
        };
        let p = Piece::new(msg, Style::Accent);
        match click {
            Some(c) => p.on_click(c),
            None => p,
        }
    }

    /// The `logs` action: ranma's log in a float, in the pager at its end or
    /// in the editor on its last line (`logs_open`). Made empty first, so a
    /// log nothing has written to yet still opens.
    fn open_logs(&mut self) {
        #[cfg(test)]
        {
            self.logs_opened += 1;
            return;
        }
        #[allow(unreachable_code)]
        let Some(path) = crate::journal::path() else {
            self.status = Some("logs: no state directory ($XDG_STATE_HOME, $HOME)".into());
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path);
        let quoted = format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
        let cmd = match self.config.settings.logs_open {
            config::LogsOpen::Pager => format!("less -R +G -- {quoted}"),
            config::LogsOpen::Editor => format!("\"${{VISUAL:-${{EDITOR:-vi}}}}\" + {quoted}"),
        };
        if let Err(e) = self.open_pane_with(Some(&cmd), None, None, &[], Some((80, 80))) {
            self.status = Some(format!("logs: {e:#}"));
        }
    }

    /// The folded strip's one chip: ` 2/4 nvim `, where the focused pane is
    /// among the workspace's and what it is called.
    /// The current workspace's panes as `pane_strip` draws them: each with
    /// its chip label and whether it has focus.
    pub(super) fn strip_panes(&self) -> Vec<(PaneId, String, bool)> {
        let ws = self.active();
        ws.panes()
            .into_iter()
            .map(|id| (id, self.chip_label(id), Some(id) == ws.focused))
            .collect()
    }

    fn strip_count(&self) -> Option<String> {
        let ws = self.active();
        let panes = ws.panes();
        let f = ws.focused?;
        let at = panes.iter().position(|p| *p == f)? + 1;
        Some(format!(" {at}/{} {} ", panes.len(), self.chip_label(f)))
    }

    /// Clear wakeup flags of the panes a frame just drew.
    /// Called just before a frame is drawn: re-arm the visible panes' wakeups
    /// and mark the frame clean.
    ///
    /// Before, not after. Output that arrives while the frame is being drawn
    /// may miss it; with the flag already cleared, that output sends a fresh
    /// wakeup and gets the next frame. Cleared after the draw instead, the
    /// flag would swallow that wakeup and the output would sit undrawn until
    /// some unrelated event came along: the "one keypress late" a ranma
    /// nested in another showed, where a frame arrives as several reads.
    fn begin_frame(&mut self) {
        for id in &self.visible {
            if let Some(p) = self.panes.get(id) {
                p.drawn();
            }
        }
        self.dirty = false;
    }
}

/// When nothing lies strictly in a direction (a float over tiles, say), go to the
/// pane whose centre is nearest that way.
fn nearest_by_centre(rects: &[(PaneId, Rect)], from: PaneId, dir: Dir) -> Option<PaneId> {
    let centre = |r: &Rect| (r.x as i32 * 2 + r.w as i32, r.y as i32 * 2 + r.h as i32);
    let (cx, cy) = centre(&rects.iter().find(|(id, _)| *id == from)?.1);
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, r)| {
            let (x, y) = centre(r);
            let (along, across) = match dir {
                Dir::Left => (cx - x, (y - cy).abs()),
                Dir::Right => (x - cx, (y - cy).abs()),
                Dir::Up => (cy - y, (x - cx).abs()),
                Dir::Down => (y - cy, (x - cx).abs()),
            };
            (along > 0).then_some((*id, along + across * 2))
        })
        .min_by_key(|(_, d)| *d)
        .map(|(id, _)| id)
}

/// A cpu or mem reading at or above `URGENT_PERCENT` is urgent.
fn sys_style(percent: u8) -> Style {
    if percent >= crate::sysstat::URGENT_PERCENT {
        Style::Urgent
    } else {
        Style::Normal
    }
}

/// What a Lua module returned, as bar pieces. A module with `fields`
/// returns them in a table, shown through its format (c515).
fn lua_segment(
    v: &Value,
    fields: Option<&crate::config::ModuleFields>,
    roles: &std::collections::BTreeMap<String, crate::theme::RoleDef>,
    who: &str,
) -> Segment {
    // A table with `text` is a state the fields do not cover ("net down"),
    // shown as it is, as is a plain string.
    if let (Some(f), Value::Table(t)) = (fields, v)
        && t.get::<Value>("text").is_ok_and(|v| v.is_nil())
    {
        return match module_fields_text(f, t) {
            Ok(text) => {
                let style: Option<String> = t.get("style").ok().flatten();
                let st = style
                    .as_deref()
                    .map_or(Style::Normal, |s| Style::from_name_or_normal(s, roles, who));
                vec![Piece::new(text, st)]
            }
            Err(e) => {
                crate::journal::error(format!("{who}: {e}"));
                vec![Piece::new(e, Style::Urgent).on_click(Click::Logs)]
            }
        };
    }
    match v {
        Value::Nil => Vec::new(),
        Value::String(s) => vec![Piece::new(s.to_string_lossy(), Style::Normal)],
        Value::Integer(i) => vec![Piece::new(i.to_string(), Style::Normal)],
        Value::Number(n) => vec![Piece::new(n.to_string(), Style::Normal)],
        Value::Table(t) => {
            let text: String = t.get("text").unwrap_or_default();
            let style: Option<String> = t.get("style").ok().flatten();
            // A role this theme lacks is drawn as normal, as a configured
            // style is: the module may be written for another theme.
            let st = style
                .as_deref()
                .map_or(Style::Normal, |s| Style::from_name_or_normal(s, roles, who));
            vec![Piece::new(text, st)]
        }
        other => vec![Piece::new(
            format!("module returned a {}", other.type_name()),
            Style::Urgent,
        )],
    }
}

/// A fields module's table through its format. Strict, as config is: a key
/// that is not one of its fields (or `style`) is an error naming it, and a
/// value is a string or a number.
fn module_fields_text(f: &crate::config::ModuleFields, t: &mlua::Table) -> Result<String, String> {
    let mut values: HashMap<String, String> = HashMap::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(|e| e.to_string())?;
        let Value::String(k) = k else {
            return Err(format!(
                "returned a {} key, not a field name",
                k.type_name()
            ));
        };
        let k = k.to_string_lossy();
        if k == "style" {
            continue;
        }
        if !f.names.contains(&k) {
            return Err(format!(
                "returned `{k}`, not one of its fields ({})",
                f.names.join(", ")
            ));
        }
        let v = match v {
            Value::String(s) => s.to_string_lossy(),
            Value::Integer(i) => i.to_string(),
            Value::Number(n) => n.to_string(),
            other => return Err(format!("field `{k}` is a {}, not text", other.type_name())),
        };
        values.insert(k, v);
    }
    Ok(f.format.render(|n| values.get(n).cloned()))
}

/// The bytes a chord would have sent had it not been the leader.
pub(super) fn chord_bytes(chord: crate::keys::Chord, modes: input::PaneModes) -> Option<Vec<u8>> {
    input::encode_key(&chord_event(chord), modes)
}

/// The key event a terminal would report for `chord`.
pub(super) fn chord_event(chord: crate::keys::Chord) -> KeyEvent {
    use crate::keys::Key;
    use crossterm::event::{KeyCode, KeyModifiers};
    let code = match chord.key {
        Key::Char(c) => KeyCode::Char(c),
        Key::Space => KeyCode::Char(' '),
        Key::Left => KeyCode::Left,
        Key::Right => KeyCode::Right,
        Key::Up => KeyCode::Up,
        Key::Down => KeyCode::Down,
        Key::Return => KeyCode::Enter,
        Key::Tab => KeyCode::Tab,
        Key::Backspace => KeyCode::Backspace,
        Key::Escape => KeyCode::Esc,
        Key::Delete => KeyCode::Delete,
        Key::Home => KeyCode::Home,
        Key::End => KeyCode::End,
        Key::PageUp => KeyCode::PageUp,
        Key::PageDown => KeyCode::PageDown,
        Key::F(n) => KeyCode::F(n),
    };
    let mut mods = KeyModifiers::NONE;
    mods.set(KeyModifiers::CONTROL, chord.mods.ctrl);
    mods.set(KeyModifiers::ALT, chord.mods.alt);
    mods.set(KeyModifiers::SHIFT, chord.mods.shift);
    KeyEvent::new(code, mods)
}

pub(super) fn spawn_input_thread(tx: Sender<AppEvent>) {
    let resizes = tx.clone();
    if let Err(e) = crate::winch::spawn(crossterm::terminal::size, move |cols, rows| {
        resizes
            .send(AppEvent::Input(Event::Resize(cols, rows)))
            .is_ok()
    }) {
        eprintln!("ranma: watching for resizes: {e}");
    }
    std::thread::Builder::new()
        .name("input".into())
        .spawn(move || {
            loop {
                match crossterm::event::read() {
                    Ok(ev) if crate::winch::from_crossterm(&ev) => {}
                    Ok(ev) => {
                        if tx.send(AppEvent::Input(ev)).is_err() {
                            return;
                        }
                    }
                    Err(_) => {
                        let _ = tx.send(AppEvent::InputClosed);
                        return;
                    }
                }
            }
        })
        .expect("spawning the input thread");
}

/// Watch the config directory with inotify: no polling, no cost while idle.
/// Returns the watcher, which stops watching when dropped.
///
/// Dotfiles usually make `init.lua` (or `themes/`) a symlink into a repo, and
/// inotify reports changes to a symlink's *target* only to a watch on the
/// target's own directory. So the directories behind any such links are watched
/// too, or saving through the link would never reload. So are the packages
/// `ranma.packadd` loaded from outside it: a plugin manager's clones, a
/// checkout being worked on.
pub(super) fn watch_config(
    tx: Sender<AppEvent>,
    packages: &[std::path::PathBuf],
) -> Option<notify::RecommendedWatcher> {
    use notify::{RecursiveMode, Watcher};
    let dir = config::config_dir().filter(|d| d.is_dir())?;
    let mut w = match notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
        match ev {
            Ok(ev) if config_event_matters(&ev) => {
                let _ = tx.send(AppEvent::ConfigChanged);
            }
            Ok(_) => {}
            // The kernel's queue overflowing comes as a rescan event (above);
            // anything else is worth a line, since a reload may be missed.
            Err(e) => crate::journal::warn(format!("config watch: {e}")),
        }
    }) {
        Ok(w) => w,
        // Without a word this was a server that silently never reloaded
        // (inotify out of instances on a busy box, card c520).
        Err(e) => {
            crate::journal::warn(format!(
                "config watch: cannot watch {}: {e}; edits reload only with the reload action",
                dir.display()
            ));
            return None;
        }
    };
    if let Err(e) = w.watch(&dir, RecursiveMode::Recursive) {
        crate::journal::warn(format!(
            "config watch: cannot watch {}: {e}; edits reload only with the reload action",
            dir.display()
        ));
        return None;
    }
    for (entry, mode) in config_link_targets(&dir) {
        // Best effort: a dangling link simply is not watched.
        let _ = w.watch(&entry, mode);
    }
    let real = dir.canonicalize().unwrap_or(dir);
    for p in packages.iter().filter(|p| !p.starts_with(&real)) {
        let _ = w.watch(p, RecursiveMode::Recursive);
    }
    Some(w)
}

/// Whether a file event in the config can change what loads: a `.lua` or
/// `.toml`, a plugin directory linked in or taken out (no file of it changed,
/// but what loads did), or the kernel saying it dropped events, after which
/// anything may have changed.
fn config_event_matters(ev: &notify::Event) -> bool {
    if ev.need_rescan() {
        return true;
    }
    !ev.kind.is_access()
        && ev.paths.iter().any(|p| {
            matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("lua") | Some("toml")
            ) || matches!(
                p.file_name().and_then(|n| n.to_str()),
                Some("plugin" | "lua" | "pack")
            )
        })
}

/// Directories behind symlinks in the config dir that need their own watch:
/// the parent of a linked `init.lua`, every directory linked in at the top
/// (`themes/`, `lua/`, `plugin/`, `pack/`, and any other: profiles.ranma's
/// `profiles/`, a folder `init.lua` reads), and each linked package.
fn config_link_targets(dir: &std::path::Path) -> Vec<(std::path::PathBuf, notify::RecursiveMode)> {
    let mut out = Vec::new();
    let init = dir.join("init.lua");
    if init.is_symlink()
        && let Some(parent) = init
            .canonicalize()
            .ok()
            .and_then(|p| p.parent().map(Into::into))
    {
        out.push((parent, notify::RecursiveMode::NonRecursive));
    }
    // Directories a dotfiles repo or a cloned plugin is linked in as: any at
    // the top, since what a config reads is not only ranma's own folders,
    // and each package under `pack/*/start/`.
    let packages = std::fs::read_dir(dir.join("pack"))
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|pack| {
            std::fs::read_dir(pack.path().join("start"))
                .into_iter()
                .flatten()
        })
        .flatten()
        .map(|e| e.path());
    let top = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path());
    for d in top.chain(packages) {
        if d.is_symlink()
            && d.is_dir()
            && let Ok(t) = d.canonicalize()
        {
            out.push((t, notify::RecursiveMode::Recursive));
        }
    }
    out
}

pub(super) fn cursor_style(c: CursorState) -> SetCursorStyle {
    match (c.shape, c.blinking) {
        (CursorShape::Beam, true) => SetCursorStyle::BlinkingBar,
        (CursorShape::Beam, false) => SetCursorStyle::SteadyBar,
        (CursorShape::Underline, true) => SetCursorStyle::BlinkingUnderScore,
        (CursorShape::Underline, false) => SetCursorStyle::SteadyUnderScore,
        (_, true) => SetCursorStyle::BlinkingBlock,
        (_, false) => SetCursorStyle::SteadyBlock,
    }
}

/// Between the caps: on `role`'s ground when it has one (a module's
/// `style`, else the role its text is in), a pill of that colour
/// between the role's caps, else the side's (cards c444, c445). With
/// arrows the pills abut, so there are no caps.
fn between_caps(
    s: Segment,
    role: Option<crate::theme::RoleDef>,
    shape: &crate::theme::SideShape,
) -> Segment {
    use crate::theme::Join;
    let role = role.filter(|r| r.bg.is_some()).or_else(|| {
        s.iter()
            .find(|p| !p.text.is_empty())
            .and_then(|p| match p.style {
                Style::Role(r) if r.bg.is_some() => Some(r),
                _ => None,
            })
    });
    let arrows = shape.join == Join::Arrows;
    match role {
        Some(r) => {
            let own = r.left.is_some() || r.right.is_some();
            let (l, rt) = if arrows {
                (String::new(), String::new())
            } else if own {
                (
                    r.left.map(String::from).unwrap_or_default(),
                    r.right.map(String::from).unwrap_or_default(),
                )
            } else {
                (shape.module_left.clone(), shape.module_right.clone())
            };
            let pads = if own {
                (r.padding_left, r.padding_right)
            } else {
                (shape.module_padding_left, shape.module_padding_right)
            };
            let mut out = bar::boxed_in(s, (&l, &rt), pads, Style::RoleCap(r), Style::Role(r));
            for p in &mut out {
                p.ground = r.bg;
                // Plain text on a role's ground is in that role's
                // `fg` and attributes: the pill's text colour. Text
                // a module styled itself (dim, accent, urgent, its
                // own role) keeps its own.
                if p.style == Style::Normal {
                    p.style = Style::Role(r);
                }
            }
            out
        }
        None if arrows => bar::boxed(
            s,
            "",
            "",
            shape.module_padding_left.max(1),
            shape.module_padding_right.max(1),
        ),
        None => bar::boxed(
            s,
            &shape.module_left,
            &shape.module_right,
            shape.module_padding_left,
            shape.module_padding_right,
        ),
    }
}

/// A module's text on the ground it stands on, in a bar of either shape.
fn stand(
    s: Segment,
    role: Option<crate::theme::RoleDef>,
    shape: &crate::theme::SideShape,
    large: bool,
) -> Segment {
    let mut out = between_caps(s, role, shape);
    // A module stands on its ground (`module_bg`, its role's): its
    // pieces are marked so between caps (`bar::boxed_in`), and with
    // none (pills that abut with arrows, a side with no caps) they
    // are marked here, so it stands on it all the same, its text and
    // workspaces as much as its padding (cards c466, c468).
    let capped = out
        .iter()
        .any(|p| p.boxed || matches!(p.style, Style::Cap | Style::RoleCap(_)));
    if !capped && !large {
        for p in &mut out {
            p.boxed = true;
        }
    }
    out
}

/// A bar entry: its pill, and the priority it gives way at (card c447).
type Entry = (Segment, Option<u8>);

/// Drop entries whole, lowest priority first (a tie, the leftmost: left
/// side, centre, right), until the three sides fit in `cols` with a cell
/// between those that show. `width` is a side's width as drawn. Entries
/// without a priority stay, to be cut as before.
fn drop_by_priority(
    sides: &mut [Vec<Entry>; 3],
    cols: usize,
    width: impl Fn(&[Entry], usize) -> usize,
) {
    loop {
        let ws: Vec<usize> = (0..3).map(|i| width(&sides[i], i)).collect();
        let shown = ws.iter().filter(|w| **w > 0).count();
        if ws.iter().sum::<usize>() + shown.saturating_sub(1) <= cols {
            return;
        }
        let lowest = sides
            .iter()
            .enumerate()
            .flat_map(|(i, side)| {
                side.iter()
                    .enumerate()
                    .filter(|(_, (s, _))| bar::width(s) > 0)
                    .filter_map(move |(k, (_, p))| p.map(|p| (p, i, k)))
            })
            .min();
        let Some((_, i, k)) = lowest else { return };
        sides[i].remove(k);
    }
}

#[cfg(test)]
mod tests {
    use super::screen::KEYS_WAIT_FOR_TESTS;
    use super::*;
    use crate::theme::BorderStyle;

    fn app(user: Option<&str>) -> App {
        let config = crate::config::load_from(None, None, user).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        // Never the user's saved layouts or config directory: a test would
        // count them, or write there.
        a.layouts_dir = None;
        a.config_dir = None;
        a
    }

    /// An upgrade keeps the profile in use, and an older build's handover,
    /// which never said, reads as none.
    #[test]
    fn the_handover_carries_the_profile_in_use() {
        let mut a = app(Some(
            r#"ranma.profile("p", { set = { layout = "master" } })"#,
        ));
        assert_eq!(a.hand_over().profile, None);
        a.use_profile(Some("p"));
        let mut json = serde_json::to_value(a.hand_over()).unwrap();
        assert_eq!(json["profile"], "p");
        let state: upgrade::State = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(state.profile.as_deref(), Some("p"));
        json.as_object_mut().unwrap().remove("profile");
        let older: upgrade::State = serde_json::from_value(json).unwrap();
        assert_eq!(older.profile, None);
    }

    fn with_pane(app: &mut App, id: PaneId) {
        let ws = app.workspaces.get_mut(&1).unwrap();
        ws.tree
            .insert(id, None, None, crate::layout::Placement::Dwindle);
        ws.focused = Some(id);
    }

    #[test]
    fn mouse_binds_act_on_the_pane_under_the_pointer() {
        use crossterm::event::{
            KeyModifiers as K, MouseButton as B, MouseEvent as M, MouseEventKind as E,
        };
        let ev = |kind, x, y, modifiers| M {
            kind,
            column: x,
            row: y,
            modifiers,
        };
        let mut a = app(Some(
            r#"
            ranma.mouse("alt+middle@pane", "close_pane")
            ranma.mouse("double@background", function(e) clicked = e.workspace end)
            "#,
        ));
        for id in [1, 2] {
            with_pane(&mut a, id);
        }
        a.workspaces.get_mut(&1).unwrap().focused = Some(1);
        let f = a.frame();
        let v2 = f.views.iter().find(|v| v.id == 2).unwrap().inner;
        let (x, y) = (v2.x + 1, v2.y + 1);
        // A plain middle press in a pane is its program's: no bind.
        assert!(!a.mouse_bind(&ev(E::Down(B::Middle), x, y, K::NONE)));
        a.handle_mouse(ev(E::Down(B::Middle), x, y, K::ALT));
        assert!(!a.workspaces[&1].contains(2), "the pane clicked closed");
        assert!(a.workspaces[&1].contains(1), "not the one that had focus");

        let mut b = app(Some(
            r#"ranma.mouse("double@background", function(e) clicked = e.workspace end)"#,
        ));
        b.handle_mouse(ev(E::Down(B::Left), 10, 5, K::NONE));
        assert!(
            b.config
                .lua
                .globals()
                .get::<Option<u8>>("clicked")
                .unwrap()
                .is_none(),
            "one press is not a double"
        );
        b.handle_mouse(ev(E::Down(B::Left), 10, 5, K::NONE));
        assert_eq!(
            b.config.lua.globals().get::<Option<u8>>("clicked").unwrap(),
            Some(1)
        );
    }

    #[test]
    fn the_new_hooks_fire_and_before_close_can_keep_a_pane() {
        let mut a = app(Some(
            r#"
            seen = {}
            local function note(name) return function(e)
              seen[#seen + 1] = name .. ":" .. tostring(e.pane or e.workspace)
                .. ":" .. tostring(e.layout or e.name or e.floating or e.cols or "")
            end end
            for _, ev in ipairs { "layout_change", "float_change", "workspace_rename", "pane_resize" } do
              ranma.on(ev, note(ev))
            end
            ranma.on("before_close", function(e) return e.pane ~= 2 end)
            "#,
        ));
        for id in [1, 2] {
            with_pane(&mut a, id);
        }
        let seen = |a: &App| -> Vec<String> {
            let t: mlua::Table = a.config.lua.globals().get("seen").unwrap();
            t.sequence_values::<String>().map(|v| v.unwrap()).collect()
        };
        let clear = |a: &App| {
            a.config.lua.load("seen = {}").exec().unwrap();
        };
        a.run_action(Action::WorkspaceLayout(Some(
            crate::action::LayoutPick::Named(Layout::Master),
        )));
        assert!(
            seen(&a).contains(&"layout_change:1:master".to_string()),
            "{:?}",
            seen(&a)
        );
        clear(&a);
        a.rename_workspace(1, "code");
        a.rename_workspace(1, "code");
        assert_eq!(
            seen(&a)
                .iter()
                .filter(|s| s.starts_with("workspace_rename"))
                .count(),
            1,
            "a rename to the same name is no event: {:?}",
            seen(&a)
        );
        clear(&a);
        a.toggle_floating_pane(2);
        assert!(
            seen(&a).contains(&"float_change:2:true".to_string()),
            "{:?}",
            seen(&a)
        );
        // before_close: 2 is kept, 1 is not.
        a.workspaces.get_mut(&1).unwrap().focused = Some(2);
        a.run_action(Action::ClosePane);
        assert!(a.workspaces[&1].contains(2), "the hook kept pane 2");
        a.workspaces.get_mut(&1).unwrap().focused = Some(1);
        a.run_action(Action::ClosePane);
        assert!(!a.workspaces[&1].contains(1), "pane 1 closed");
    }

    #[test]
    fn dragging_a_floats_bottom_left_corner_grows_it_to_the_left() {
        use crossterm::event::{
            KeyModifiers as K, MouseButton as B, MouseEvent as M, MouseEventKind as E,
        };
        let ev = |kind, x, y| M {
            kind,
            column: x,
            row: y,
            modifiers: K::NONE,
        };
        let mut a = app(None);
        for id in [1, 2] {
            with_pane(&mut a, id);
        }
        a.toggle_floating_pane(2);
        let outer = |a: &App| a.frame().views.iter().find(|v| v.id == 2).unwrap().outer;
        let o = outer(&a);
        let (x, y) = (o.x, o.bottom() - 1);
        a.handle_mouse(ev(E::Down(B::Left), x, y));
        a.handle_mouse(ev(E::Drag(B::Left), x - 4, y));
        a.handle_mouse(ev(E::Up(B::Left), x - 4, y));
        let r = outer(&a);
        assert_eq!(r.right(), o.right(), "the right edge stays where it was");
        assert_eq!(r.x, o.x - 4, "the left edge follows the pointer");
        assert_eq!((r.y, r.h), (o.y, o.h), "a sideways drag keeps the height");

        // The left border, mid-height, holds only the left edge.
        let o = r;
        let (x, y) = (o.x, o.y + o.h / 2);
        a.handle_mouse(ev(E::Down(B::Left), x, y));
        a.handle_mouse(ev(E::Drag(B::Left), x + 3, y + 2));
        a.handle_mouse(ev(E::Up(B::Left), x + 3, y + 2));
        let r = outer(&a);
        assert_eq!((r.x, r.right()), (o.x + 3, o.right()));
        assert_eq!(
            (r.y, r.h),
            (o.y, o.h),
            "the left border does not size the height"
        );
    }

    #[test]
    fn a_placement_in_lua_lays_the_workspace_out_and_hears_its_keys() {
        let mut a = app(Some(
            r#"
            ranma.placement("left-big", function(ws)
              if ws.message == "equalize" then ws.state.even = true end
              local rest = {}
              for i = 2, #ws.panes do rest[#rest + 1] = ws.panes[i] end
              local right = #rest == 1 and rest[1] or ranma.v(table.unpack(rest))
              if #ws.panes == 1 then return ws.panes[1] end
              return ranma.h(ws.state.even and 0.5 or 0.7, ws.panes[1], right)
            end)
            ranma.placement("broken", function(ws) return ranma.h(ws.panes[1], nil) end)
            ranma.set { layout = "left-big" }
            "#,
        ));
        for id in [1, 2, 3] {
            with_pane(&mut a, id);
        }
        a.relayout();
        let rects = |a: &App| -> HashMap<PaneId, Rect> {
            a.workspaces[&1]
                .tree
                .layout(Rect::new(0, 0, 100, 40), 0)
                .into_iter()
                .collect()
        };
        let r = rects(&a);
        assert_eq!(r[&1].w, 70, "the first pane takes 70%: {r:?}");
        assert_eq!(
            (r[&2].x, r[&3].x),
            (70, 70),
            "the rest stacked on the right"
        );
        assert!(r[&2].y < r[&3].y);
        // A key on this workspace is the policy's message.
        a.run_action(Action::Equalize);
        assert_eq!(
            rects(&a)[&1].w,
            50,
            "the policy kept state from the message"
        );
        // A broken policy: dwindle stays, and the toast names the node.
        a.config.settings.layout = Layout::Lua(crate::placement::find("broken").unwrap());
        with_pane(&mut a, 4);
        a.relayout();
        assert_eq!(
            a.workspaces[&1].tree.panes().len(),
            4,
            "the tree is dwindle's, whole"
        );
        let toasts: Vec<String> = a
            .toast_layout()
            .iter()
            .map(|(t, _, _)| t.text.clone())
            .collect();
        assert!(
            toasts
                .iter()
                .any(|t| t.contains("broken") && t.contains("two children or more")),
            "{toasts:?}"
        );
        // Naming a policy this configuration does not declare is a load error.
        let err = format!(
            "{:#}",
            crate::config::load_from(None, None, Some(r#"ranma.set { layout = "left-big" }"#))
                .unwrap_err()
        );
        assert!(err.contains("no ranma.placement"), "{err}");
        assert!(
            crate::config::load_from(
                None,
                None,
                Some(r#"ranma.placement("dwindle", function() end)"#)
            )
            .is_err()
        );
    }

    #[test]
    fn a_panes_own_looks_merge_the_later_over_the_earlier() {
        let mut a = app(Some(
            r##"ranma.rule { command = "ssh prod*", style = { border_active = "#ff0000", title_format = " PROD " } }"##,
        ));
        for id in [1, 2] {
            with_pane(&mut a, id);
        }
        a.apply_command_rules(2, "ssh prod-db", false);
        assert!(a.pane_theme(1).is_none(), "an unstyled pane is the theme");
        let t = a.pane_theme(2).unwrap();
        assert_eq!(t.colors.border_active, crate::theme::Color::Rgb(255, 0, 0));
        // pane:style later: replaces what it names, keeps the rest.
        a.style_pane(2, toml::from_str(r##"border_active = "#0000ff""##).unwrap());
        let t = a.pane_theme(2).unwrap();
        assert_eq!(t.colors.border_active, crate::theme::Color::Rgb(0, 0, 255));
        assert!(t.border.title_format.render(|_| None).contains("PROD"));
        let err = format!(
            "{:#}",
            crate::config::load_from(
                None,
                None,
                Some("ranma.rule { command = 'x', style = { colour = 'red' } }")
            )
            .unwrap_err()
        );
        assert!(err.contains("colour"), "{err}");
    }

    #[test]
    fn a_rules_named_group_gathers_the_panes_it_matches() {
        let mut a = app(Some(
            r#"ranma.rule { command = "ssh*", group = "servers" }"#,
        ));
        for id in [1, 2, 3, 4] {
            with_pane(&mut a, id);
        }
        a.apply_command_rules(2, "ssh vps", false);
        a.apply_command_rules(4, "ssh prod", false);
        let l = a.workspaces[&1]
            .tree
            .layout_full(Rect::new(0, 0, 80, 24), 0);
        assert_eq!(l.tab_bars.len(), 1, "one group: {:?}", l.tab_bars);
        assert_eq!(
            l.tab_bars[0].tabs,
            vec![2, 4],
            "both ssh panes, nothing else"
        );
        assert_eq!(l.visible.len(), 3, "1 and 3 stay tiled beside the group");
        assert_eq!(a.pane_groups.get(&4).map(String::as_str), Some("servers"));
        for (src, needle) in [
            (
                "ranma.rule { command = 'x', group = 'g', float = true }",
                "not both",
            ),
            ("ranma.rule { command = 'x', group = ' ' }", "is a name"),
        ] {
            let err = format!(
                "{:#}",
                crate::config::load_from(None, None, Some(src)).unwrap_err()
            );
            assert!(err.contains(needle), "{src}: {err}");
        }
    }

    #[test]
    fn closing_a_float_focuses_the_one_left_on_top() {
        let mut a = app(None);
        // A cascaded pile in the scratchpad, 3 on top and focused.
        for id in 1..=3u16 {
            a.scratch
                .floating
                .push((id as PaneId, Rect::new(10 + 3 * id, 5 + id, 30, 10)));
        }
        a.scratch.focused = Some(3);
        a.scratch_shown = true;
        a.detach(3);
        assert_eq!(
            a.scratch.focused,
            Some(2),
            "the float under it, not one buried"
        );
        assert_eq!(a.scratch.floating.last().unwrap().0, 2);

        // Focus on a float that is not on top (a click raises, but a hook may not).
        a.scratch.floating.push((4, Rect::new(40, 10, 30, 10)));
        a.scratch.focused = Some(2);
        a.detach(2);
        assert_eq!(a.scratch.focused, Some(4));
    }

    #[test]
    fn next_layout_steps_through_tmuxs_presets() {
        let mut a = app(None);
        for id in 1..=3 {
            with_pane(&mut a, id);
        }
        a.active_mut().fullscreen = true;
        a.run_action(Action::NextLayout);
        assert_eq!(a.active().preset, Some(Preset::EvenHorizontal));
        assert!(!a.active().fullscreen, "a layout is for seeing every tile");
        let rows: Vec<u16> = a.frame().views.iter().map(|v| v.outer.y).collect();
        assert!(rows.iter().all(|y| *y == rows[0]), "side by side: {rows:?}");
        a.run_action(Action::NextLayout);
        assert_eq!(a.active().preset, Some(Preset::EvenVertical));
        a.run_action("select_layout tiled".parse().unwrap());
        a.run_action(Action::NextLayout);
        assert_eq!(a.active().preset, Some(Preset::EvenHorizontal), "wraps");
        assert_eq!(a.active().tree.panes(), vec![1, 2, 3], "every pane kept");
    }

    /// Milestone 13's last item: one workspace a strip beside dwindle ones.
    #[test]
    fn a_workspace_can_have_a_layout_of_its_own() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        with_pane(&mut a, 2);
        a.run_action("workspace_layout scrolling".parse().unwrap());
        assert_eq!(a.active().layout, Some(Layout::Scrolling));
        assert!(a.in_strip(), "the tree is a strip now");
        assert_eq!(a.status.as_deref(), Some("workspace 1: layout scrolling"));
        // The next workspace follows the setting.
        a.run_action("workspace 2".parse().unwrap());
        with_pane_in(&mut a, 2, 3);
        with_pane_in(&mut a, 2, 4);
        a.relayout();
        assert_eq!(a.layout_here(), Layout::Dwindle);
        assert!(!a.in_strip());
        // Its own layout can be master while the setting stays dwindle: the
        // first pane on the left, the other stacked right of it.
        a.run_action("workspace_layout master".parse().unwrap());
        with_pane_in(&mut a, 2, 5);
        a.relayout();
        let x = |a: &App, id| a.frame().views.iter().find(|v| v.id == id).unwrap().outer.x;
        assert_eq!(x(&a, 3), 0);
        assert!(x(&a, 4) > 0 && x(&a, 4) == x(&a, 5), "4 and 5 stacked");
        // Back on 1, still a strip; back to the setting, the columns become
        // a row of weights and every pane stays.
        a.run_action("workspace 1".parse().unwrap());
        assert!(a.in_strip());
        a.run_action("workspace_layout default".parse().unwrap());
        assert_eq!(a.active().layout, None);
        assert!(!a.active().tree.is_strip());
        assert_eq!(a.active().tree.panes(), vec![1, 2]);
        assert_eq!(
            a.status.as_deref(),
            Some("workspace 1: layout dwindle (the setting)")
        );
        // The scratchpad has no layout to give.
        a.run_action(Action::ScratchpadToggle);
        a.run_action("workspace_layout monocle".parse().unwrap());
        assert_eq!(a.status.as_deref(), Some("scratchpad panes always float"));
        assert_eq!(a.workspaces[&1].layout, None);
        // Bare, a picker: the setting first, marked as the choice here.
        a.run_action(Action::ScratchpadToggle);
        a.run_action(Action::WorkspaceLayout(None));
        let p = a.picker.as_ref().unwrap();
        assert_eq!(p.kind, crate::picker::Kind::WorkspaceLayout);
        let items = p.visible();
        assert_eq!(items.len(), 6);
        assert_eq!(items[0].label, "default (dwindle)");
        assert!(items[0].current);
    }

    #[test]
    fn master_refuses_a_preset_it_would_undo() {
        let mut a = app(Some(r#"ranma.set { layout = "master" }"#));
        for id in 1..=3 {
            with_pane(&mut a, id);
        }
        a.run_action("select_layout even-vertical".parse().unwrap());
        assert_eq!(a.active().preset, None);
        assert!(a.status.as_deref().is_some_and(|s| s.contains("master")));
        a.run_action("select_layout main-vertical".parse().unwrap());
        assert_eq!(a.active().preset, Some(Preset::MainVertical));
    }

    #[test]
    fn a_click_off_the_scratchpad_hides_it() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.scratch.floating.push((2, Rect::new(30, 6, 20, 8)));
        a.scratch.focused = Some(2);
        let press = |x, y| {
            AppEvent::Input(Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x,
                row: y,
                modifiers: crossterm::event::KeyModifiers::NONE,
            }))
        };
        for mode in [Mode::Normal, Mode::Wm] {
            a.mode = mode;
            a.scratch_shown = true;
            a.handle(press(40, 10));
            assert!(a.scratch_shown, "{mode:?}: a click on its pane keeps it");
            a.handle(press(5, 3));
            assert!(!a.scratch_shown, "{mode:?}: a click beside it hides it");
            assert_eq!(a.scratch.len(), 1, "{mode:?}: hidden, not closed");
        }
    }

    #[test]
    fn enter_on_an_empty_workspace_opens_a_pane() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let mut a = app(None);
        assert!(a.focused().is_none(), "a new app starts empty");
        assert!(a.enter_opens_pane(&enter));
        assert!(
            a.enter_opens_pane(&KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
            "shift is still Enter"
        );
        for mods in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            assert!(!a.enter_opens_pane(&KeyEvent::new(KeyCode::Enter, mods)));
        }
        assert!(!a.enter_opens_pane(&KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)));
        assert!(
            a.enter_opens_pane(&KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
            "a keypad Enter sent as LF"
        );
        // With a pane there, Enter is the program's.
        with_pane(&mut a, 1);
        assert!(!a.enter_opens_pane(&enter));
    }

    #[test]
    fn init_lua_hears_which_terminal_drives() {
        let mut a = app(Some(
            r#"
            ranma.on("driver_change", function(ev)
              ranma.notify(string.format("%dx%d mobile=%s was=%s remote=%s",
                ev.cols, ev.rows, ev.mobile, ev.previous_mobile, ev.remote))
            end)
            ranma.bind("z", function()
              local c = ranma.client()
              ranma.notify(string.format("%dx%d %s", c.cols, c.rows, c.mobile))
            end)
            "#,
        ));
        a.handle(AppEvent::Input(Event::Resize(52, 34)));
        a.driven_by(true, true);
        assert_eq!(
            a.status.as_deref(),
            Some("52x34 mobile=true was=false remote=true")
        );
        a.handle(AppEvent::Input(Event::Resize(200, 50)));
        a.driven_by(false, false);
        assert_eq!(
            a.status.as_deref(),
            Some("200x50 mobile=false was=true remote=false")
        );
        a.run_bind("z".parse().unwrap(), false);
        assert_eq!(a.status.as_deref(), Some("200x50 false"));
    }

    #[test]
    fn the_copy_hook_hears_every_copy_but_its_own() {
        let mut a = app(Some(
            r#"heard = {}
            ranma.on("copy", function(ev)
              table.insert(heard, ev.source .. ":" .. ev.text .. ":" .. tostring(ev.pane))
              ranma.copy("again")  -- a hook copying does not hear itself
            end)
            ranma.bind("z", function() ranma.copy("from lua") end)"#,
        ));
        a.run_bind("z".parse().unwrap(), false);
        a.set_host_clipboard("a link", "hints", Some(3));
        let heard: Vec<String> = a.config.lua.load("return heard").eval().unwrap();
        assert_eq!(heard, ["lua:from lua:nil", "hints:a link:3"]);
    }

    #[test]
    fn plugins_hear_the_terminal_window_gain_and_lose_focus() {
        let mut a = app(Some(
            r#"heard = {}
            ranma.on("client_focus", function(ev)
              table.insert(heard, tostring(ev.focused) .. "/" .. tostring(ranma.client().focused))
            end)"#,
        ));
        a.handle(AppEvent::Input(Event::FocusLost));
        a.handle(AppEvent::Input(Event::FocusLost));
        a.handle(AppEvent::Input(Event::FocusGained));
        let heard: Vec<String> = a.config.lua.load("return heard").eval().unwrap();
        assert_eq!(heard, ["false/false", "true/true"], "once per change");
    }

    #[test]
    fn a_module_shows_new_data_when_its_plugin_says_so() {
        let mut a = app(Some(
            r#"data = "old"
            ranma.module("feed", { render = function() return data end })
            ranma.bind("z", function() data = "new" ranma.refresh_module("feed") end)"#,
        ));
        a.run_module("feed");
        assert_eq!(a.segment("feed")[0].text, "old");
        a.run_bind("z".parse().unwrap(), false);
        assert_eq!(a.segment("feed")[0].text, "new", "at once, no interval");
    }

    /// A plugin's module offers fields and a default format; the user's
    /// config replaces the format, before or after the plugin defines it,
    /// and a render returning anything but its fields is an error on the bar
    /// (c515).
    #[test]
    fn a_fields_module_shows_them_through_the_users_format() {
        let plugin = r#"
            down = "1.2M"
            ranma.module("net", {
              fields = { "down", "up", "iface" },
              format = "↓ {down}  ↑ {up}",
              render = function() return { down = down, up = 40, style = "dim" } end,
            })"#;
        let mut a = app(Some(plugin));
        a.run_module("net");
        assert_eq!(a.segment("net")[0].text, "↓ 1.2M  ↑ 40");
        assert_eq!(a.segment("net")[0].style, Style::Dim);
        // The user's format, written before the plugin's module and after.
        for user in [
            format!(
                r#"ranma.module("net", {{ format = "{{down}} │ {{up}}[ on {{iface}}]" }}) {plugin}"#
            ),
            format!(
                r#"{plugin} ranma.module("net", {{ format = "{{down}} │ {{up}}[ on {{iface}}]" }})"#
            ),
        ] {
            let mut a = app(Some(&user));
            a.run_module("net");
            assert_eq!(
                a.segment("net")[0].text,
                "1.2M │ 40",
                "no iface: its part is dropped"
            );
        }
        // A render returning what it did not declare, or a table as a value.
        let mut a = app(Some(&format!("{plugin} down = {{}}")));
        a.run_module("net");
        assert!(a.segment("net")[0].text.contains("field `down` is a table"));
        let mut a = app(Some(&plugin.replace("up = 40", "upp = 40")));
        a.run_module("net");
        let seg = &a.segment("net")[0];
        assert!(
            seg.text.contains("returned `upp`") && seg.text.contains("down, up, iface"),
            "{}",
            seg.text
        );
        assert_eq!(seg.style, Style::Urgent);
        // A state the fields do not cover: its text as it is.
        let mut a = app(Some(&plugin.replace(
            "return { down = down, up = 40, style = \"dim\" }",
            "return { text = \"net down\", style = \"urgent\" }",
        )));
        a.run_module("net");
        assert_eq!(a.segment("net")[0].text, "net down");
        assert_eq!(a.segment("net")[0].style, Style::Urgent);
    }

    #[test]
    fn plugins_read_workspace_names_and_layouts() {
        let mut a = app(Some(
            r#"ranma.layout("dev", { split = "horizontal", {}, {} })
            ranma.bind("z", function()
              local s = ranma.state()
              local l = ranma.layouts()
              ranma.notify(tostring(s.names[3]) .. " " .. l[1].name .. "/" .. tostring(l[1].saved) .. " " .. #l)
            end)"#,
        ));
        a.run_action("workspace 3".parse().unwrap());
        a.run_action("rename_workspace kumiko".parse().unwrap());
        a.run_bind("z".parse().unwrap(), false);
        assert_eq!(a.status.as_deref(), Some("kumiko dev/false 1"));
    }

    #[test]
    fn a_profile_changes_the_frame_and_plugins_read_where_they_are() {
        let mut a = app(Some(
            r#"ranma.profile("zen", {
              theme = { bar = { position = "hidden" }, border = { style = "none" }, gaps = { outer_horizontal = 0, outer_vertical = 0 } },
            })
            ranma.bind("z", function()
              local s = ranma.state()
              ranma.notify(tostring(s.profile) .. " " .. tostring(s.fullscreen) .. " " .. s.layout .. " " .. tostring(s.own_layout))
            end)"#,
        ));
        with_pane(&mut a, 1);
        let base = a.config.theme.border.style;
        a.run_action("profile zen".parse().unwrap());
        assert_eq!(
            a.config.theme.bar.position,
            crate::theme::BarPosition::Hidden
        );
        assert_eq!(a.config.theme.border.style, BorderStyle::None);
        a.run_action("fullscreen on".parse().unwrap());
        a.run_action("fullscreen on".parse().unwrap());
        a.run_bind("z".parse().unwrap(), false);
        assert_eq!(
            a.status.as_deref(),
            Some("zen true dwindle false"),
            "on twice is still on"
        );
        a.run_action("profile none".parse().unwrap());
        assert_eq!(a.config.theme.border.style, base, "back exactly");
        a.run_action("fullscreen off".parse().unwrap());
        a.run_bind("z".parse().unwrap(), false);
        assert_eq!(a.status.as_deref(), Some("nil false dwindle false"));
    }

    #[test]
    fn a_profiles_theme_typo_is_a_config_error() {
        let e = crate::config::load_from(
            None,
            None,
            Some(r#"ranma.profile("z", { theme = { bar = { postion = "top" } } })"#),
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("profile(\"z\")"), "{e:#}");
    }

    #[test]
    fn unname_workspace_clears_a_name_and_lets_an_empty_one_go() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.relayout();
        a.run_action("rename_workspace code".parse().unwrap());
        a.run_action("workspace 2".parse().unwrap());
        a.run_action("rename_workspace logs".parse().unwrap());
        a.run_action("workspace 1".parse().unwrap());
        assert!(a.workspaces.contains_key(&2), "kept empty for its name");
        a.run_action("unname_workspace 2".parse().unwrap());
        assert!(!a.workspaces.contains_key(&2), "empty and unnamed: gone");
        a.run_action("unname_workspace".parse().unwrap());
        assert_eq!(a.workspaces[&1].name, None, "the current one");
        assert_eq!(a.focused(), Some(1), "its pane stays");
        // Nothing to clear, or nothing there: no error, no workspace made.
        a.run_action("unname_workspace 9".parse().unwrap());
        assert!(!a.workspaces.contains_key(&9));
    }

    #[test]
    fn a_hidden_workspace_is_kept_out_of_sight_and_still_reachable() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        with_pane(&mut a, 2);
        a.relayout();
        a.focus(2);
        a.run_action("hide_workspace 99".parse().unwrap());
        // A program parked there, out of sight.
        a.run_action("move_to_workspace_silent 99".parse().unwrap());
        a.run_action("workspace 99".parse().unwrap());
        assert_eq!(a.focused(), Some(2));
        // Shown while you are there.
        assert!(a.workspace_list().iter().any(|w| w.0 == 99));
        a.run_action("workspace 1".parse().unwrap());
        assert!(
            !a.workspace_list().iter().any(|w| w.0 == 99),
            "out of the bar and the switcher"
        );
        a.run_action("hide_workspace 2".parse().unwrap());
        a.run_action("workspace next".parse().unwrap());
        assert_eq!(a.current, 3, "next passes over a hidden one");
        a.run_action("workspace 99".parse().unwrap());
        assert_eq!(a.current, 99, "still reachable by number");
        assert_eq!(a.snapshot().hidden, vec![2, 99]);
        a.run_action("show_workspace 99".parse().unwrap());
        a.run_action("workspace 1".parse().unwrap());
        assert!(
            a.workspace_list().iter().any(|w| w.0 == 99),
            "back in the bar"
        );
    }

    #[test]
    fn a_message_with_no_bar_to_show_it_is_a_toast() {
        let mut a = app(Some(
            r#"ranma.profile("zen", { theme = { bar = { position = "hidden" } } })
            ranma.bind("z", function() ranma.notify("build done") end)"#,
        ));
        a.run_bind("z".parse().unwrap(), false);
        a.after_event();
        assert_eq!(
            a.status.as_deref(),
            Some("build done"),
            "with a bar, in the bar"
        );
        assert!(a.toasts.is_empty());
        a.status = None;
        a.run_action("profile zen".parse().unwrap());
        a.run_bind("z".parse().unwrap(), false);
        a.after_event();
        assert_eq!(a.status, None);
        assert_eq!(a.toasts.len(), 1, "no bar: a toast");
    }

    #[test]
    fn plugins_hear_their_module_come_on_screen_and_go_off() {
        let mut a = app(Some(
            r#"heard = {}
            ranma.module("feed", { render = function() return "x" end })
            ranma.bar { right = { "feed", "clock" } }
            ranma.profile("zen", { theme = { bar = { position = "hidden" } } })
            ranma.on("module_shown", function(ev) if ev.name == "feed" then table.insert(heard, "shown") end end)
            ranma.on("module_hidden", function(ev) if ev.name == "feed" then table.insert(heard, "hidden") end end)
            ranma.bind("z", function() table.insert(heard, tostring(ranma.module_shown("feed"))) end)"#,
        ));
        a.after_event();
        a.run_bind("z".parse().unwrap(), false);
        a.run_action("profile zen".parse().unwrap());
        a.after_event();
        a.run_bind("z".parse().unwrap(), false);
        a.run_action("profile none".parse().unwrap());
        a.after_event();
        a.after_event();
        let heard: Vec<String> = a.config.lua.load("return heard").eval().unwrap();
        assert_eq!(
            heard,
            ["shown", "true", "hidden", "false", "shown"],
            "once per change"
        );
    }

    #[test]
    fn exit_mode_from_lua_leaves_wm_mode() {
        let mut a = app(Some(
            r#"ranma.bind("z", function() ranma.action("exit_mode") end, { exit = false })"#,
        ));
        a.set_mode(Mode::Wm);
        a.run_bind("z".parse().unwrap(), false);
        assert_eq!(
            a.mode,
            Mode::Normal,
            "a bind that keeps WM mode asked to leave it"
        );
    }

    /// `outer` says a ranma is around the terminal driving, as `drive` sets
    /// it before `driver_change`: init.lua can tell nested from not.
    #[test]
    fn init_lua_hears_whether_a_ranma_is_around_the_terminal() {
        let mut a = app(Some(
            r#"
            ranma.on("driver_change", function(ev)
              ranma.notify("outer=" .. tostring(ev.outer))
            end)
            ranma.bind("z", function()
              ranma.notify("client outer=" .. tostring(ranma.client().outer))
            end)
            "#,
        ));
        a.set_outer(Some(crate::nestbar::PROTOCOL));
        a.driven_by(false, true);
        assert_eq!(a.status.as_deref(), Some("outer=true"));
        a.run_bind("z".parse().unwrap(), false);
        assert_eq!(a.status.as_deref(), Some("client outer=true"));
        a.set_outer(None);
        a.driven_by(false, false);
        assert_eq!(a.status.as_deref(), Some("outer=false"));
    }

    #[test]
    fn a_hook_switches_profiles_for_the_terminal_driving() {
        let mut a = app(Some(
            r#"
            ranma.profile("mobile", { set = { layout = "master" } })
            ranma.on("driver_change", function(c)
              ranma.use_profile(c.mobile and "mobile" or nil)
            end)
            "#,
        ));
        a.driven_by(true, false);
        assert_eq!(a.config.settings.layout, Layout::Master);
        assert_eq!(a.config.profile.as_deref(), Some("mobile"));
        a.driven_by(false, false);
        assert_eq!(a.config.settings.layout, Layout::Dwindle);
        assert_eq!(a.config.profile, None);
        a.run_action("profile nope".parse().unwrap());
        assert!(
            a.status
                .as_deref()
                .unwrap_or("")
                .contains("no profile `nope`")
        );
    }

    #[test]
    fn plugins_list_the_profiles_and_hear_them_change() {
        let mut a = app(Some(
            r#"
            seen = {}
            ranma.profile("present", { toolbars = {} })
            ranma.profile("mobile", { set = { layout = "master" }, bar = { right = { "mode" } } })
            ranma.on("profile_change", function(e)
              seen[#seen + 1] = tostring(e.profile) .. "<" .. tostring(e.previous)
              listed = ranma.profiles()
            end)
            "#,
        ));
        let lua = &a.config.lua;
        assert!(
            lua.load("return ranma.profiles()")
                .eval::<mlua::Table>()
                .is_err(),
            "at load there is no runtime to read"
        );
        let seen = |a: &App| -> Vec<String> {
            let t: mlua::Table = a.config.lua.globals().get("seen").unwrap();
            t.sequence_values::<String>().map(|v| v.unwrap()).collect()
        };
        a.run_action("profile mobile".parse().unwrap());
        a.run_action("profile mobile".parse().unwrap());
        assert_eq!(
            seen(&a),
            vec!["mobile<nil"],
            "the same profile again is no change"
        );
        let got: Vec<(String, bool, Option<String>, Option<u32>)> = a
            .config
            .lua
            .load(
                "local out = {}
                 for _, p in ipairs(listed) do
                   out[#out + 1] = { p.name, p.active, p.source, p.line }
                 end
                 return out",
            )
            .eval::<mlua::Table>()
            .unwrap()
            .sequence_values::<mlua::Table>()
            .map(|t| {
                let t = t.unwrap();
                (
                    t.get(1).unwrap(),
                    t.get(2).unwrap(),
                    t.get(3).unwrap(),
                    t.get(4).unwrap(),
                )
            })
            .collect();
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(
            (got[0].0.as_str(), got[0].1),
            ("mobile", true),
            "sorted, the one in use marked"
        );
        assert_eq!((got[1].0.as_str(), got[1].1), ("present", false));
        assert!(got[0].2.is_some(), "the file that declared it: {got:?}");
        assert_eq!((got[0].3, got[1].3), (Some(4), Some(3)), "and the line");
        let declared: (String, String) = a
            .config
            .lua
            .load("return listed[1].set.layout, listed[1].bar.right[1]")
            .eval()
            .unwrap();
        assert_eq!(
            declared,
            ("master".into(), "mode".into()),
            "what it declares"
        );
        a.run_action("profile none".parse().unwrap());
        assert_eq!(seen(&a), vec!["mobile<nil", "nil<mobile"]);
        a.run_action("profile nope".parse().unwrap());
        assert_eq!(seen(&a).len(), 2, "a refused switch is no change");
    }

    #[test]
    fn a_reload_that_drops_the_profile_in_use_says_so_to_the_hook() {
        let src = r#"
            seen = {}
            ranma.on("profile_change", function(e)
              seen[#seen + 1] = tostring(e.profile) .. "<" .. tostring(e.previous)
            end)
        "#;
        let with = format!("{src}\nranma.profile('mobile', {{ set = {{ layout = 'master' }} }})");
        let mut a = app(Some(&with));
        a.run_action("profile mobile".parse().unwrap());
        let seen = |a: &App| -> Vec<String> {
            let t: mlua::Table = a.config.lua.globals().get("seen").unwrap();
            t.sequence_values::<String>().map(|v| v.unwrap()).collect()
        };
        a.adopt_config(
            crate::config::load_from(None, None, Some(&with)).unwrap(),
            a.config.profile.clone(),
        );
        assert_eq!(a.config.profile.as_deref(), Some("mobile"));
        assert!(
            seen(&a).is_empty(),
            "kept over the reload: no change to hear"
        );
        a.adopt_config(
            crate::config::load_from(None, None, Some(src)).unwrap(),
            a.config.profile.clone(),
        );
        assert_eq!(a.config.profile, None);
        assert_eq!(
            seen(&a),
            vec!["nil<mobile"],
            "the new config's hook hears it go"
        );
    }

    /// An app whose reloads load `src` again, as a real one's load init.lua.
    fn reloading_app(src: &'static str) -> App {
        let mut a = app(Some(src));
        a.reload_with = Some(Box::new(move |p| {
            crate::config::load_from_as(None, None, Some(src), p)
        }));
        a
    }

    #[test]
    fn a_hook_that_reloads_does_not_take_the_ones_after_it_down() {
        // The phone's plugin switches profile on driver_change; with a setup
        // in play that is a reload, and the hooks after it were the old Lua's.
        let mut a = reloading_app(
            r#"
            ranma.profile("phone", { setup = function() end })
            ranma.on("driver_change", function() ranma.use_profile("phone") end)
            ranma.on("driver_change", function() late = (late or 0) + 1 end)
            "#,
        );
        a.emit(HookEvent::DriverChange, |_| Ok(()));
        assert_eq!(a.config.profile.as_deref(), Some("phone"));
        a.emit(HookEvent::DriverChange, |_| Ok(()));
        let late: Option<u32> = a.config.lua.globals().get("late").unwrap();
        assert_eq!(late, Some(1), "the new configuration's hooks all run");
    }

    #[test]
    fn a_before_close_hook_that_reloads_does_not_take_ranma_down() {
        let mut a = reloading_app(
            r#"
            ranma.profile("phone", { setup = function() end })
            ranma.on("before_close", function() ranma.use_profile("phone") end)
            ranma.on("before_close", function() return true end)
            "#,
        );
        assert!(a.close_allowed(1));
        assert_eq!(a.config.profile.as_deref(), Some("phone"));
    }

    #[test]
    fn what_a_call_returned_can_be_read_after_it_reloaded() {
        let mut a = reloading_app(
            r#"
            ranma.profile("phone", { setup = function() end })
            "#,
        );
        let v: mlua::Table = a
            .call_lua(|lua| {
                lua.load(r#"ranma.use_profile("phone"); return { text = "kept" }"#)
                    .eval()
            })
            .unwrap();
        assert_eq!(a.config.profile.as_deref(), Some("phone"));
        assert_eq!(v.get::<String>("text").unwrap(), "kept");
        // The next call lets the old Lua go.
        a.call_lua(|_| Ok(())).unwrap();
        assert!(a.retired_lua.is_empty());
    }

    #[test]
    fn a_switch_to_or_from_a_profile_with_setup_reloads_for_it() {
        let src: &'static str = r#"
            seen = {}
            ranma.bind("f5", "equalize")
            ranma.on("profile_change", function(e)
              seen[#seen + 1] = tostring(e.profile) .. "<" .. tostring(e.previous)
            end)
            ranma.profile("p", { setup = function() ranma.bind("f5", "help") end })
            ranma.profile("plain", {})
            ranma.profile("boom", { setup = function() error("boom") end })
        "#;
        let mut a = app(Some(src));
        a.reload_with = Some(Box::new(move |p| {
            crate::config::load_from_as(None, None, Some(src), p)
        }));
        let f5 = |a: &App| a.config.binds[&"f5".parse().unwrap()].label.clone();
        let seen = |a: &App| -> Vec<String> {
            let t: mlua::Table = a.config.lua.globals().get("seen").unwrap();
            t.sequence_values::<String>().map(|v| v.unwrap()).collect()
        };
        let toasts = |a: &App| -> Vec<String> {
            a.toast_layout()
                .iter()
                .map(|(t, _, _)| t.text.clone())
                .collect()
        };
        a.run_action("profile p".parse().unwrap());
        assert_eq!(a.config.profile.as_deref(), Some("p"));
        assert_eq!(f5(&a), "help", "loaded again, with its setup");
        assert_eq!(seen(&a), vec!["p<nil"], "the new config's hook hears it");
        assert!(
            toasts(&a).contains(&"profile p (reloaded)".to_string()),
            "{:?}",
            toasts(&a)
        );
        a.run_action(Action::ReloadConfig);
        assert_eq!(
            (a.config.profile.as_deref(), f5(&a).as_str()),
            (Some("p"), "help"),
            "a reload keeps it whole"
        );
        assert!(seen(&a).is_empty(), "and is no change");
        a.run_action("profile plain".parse().unwrap());
        assert_eq!(
            (a.config.profile.as_deref(), f5(&a).as_str()),
            (Some("plain"), "equalize"),
            "leaving it reloads too"
        );
        assert_eq!(seen(&a), vec!["plain<p"]);
        a.run_action("profile none".parse().unwrap());
        assert_eq!(
            seen(&a),
            vec!["plain<p", "nil<plain"],
            "between overlays, no reload"
        );
        a.status = None;
        a.run_action("profile boom".parse().unwrap());
        assert_eq!(
            a.config.profile, None,
            "a setup that fails keeps the config in use"
        );
        assert!(
            a.status.as_deref().unwrap_or("").contains("config error"),
            "{:?}",
            a.status
        );
        a.run_action("profile nope".parse().unwrap());
        assert!(
            a.status
                .as_deref()
                .unwrap_or("")
                .contains("no profile `nope`")
        );
    }

    #[test]
    fn every_directory_linked_into_the_config_is_watched() {
        let root = std::env::temp_dir().join(format!("ranma-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (cfg, dots) = (root.join("cfg"), root.join("dots"));
        for d in ["themes", "profiles", "pack/p/start/x"] {
            std::fs::create_dir_all(dots.join(d)).unwrap();
        }
        std::fs::create_dir_all(cfg.join("pack/p/start")).unwrap();
        std::fs::create_dir_all(cfg.join("own")).unwrap();
        std::fs::write(dots.join("init.lua"), "").unwrap();
        std::fs::write(dots.join("a.lua"), "").unwrap();
        let link = |from: &str, to: &str| {
            std::os::unix::fs::symlink(dots.join(from), cfg.join(to)).unwrap()
        };
        link("init.lua", "init.lua");
        link("themes", "themes");
        link("profiles", "profiles");
        link("a.lua", "a.lua");
        link("pack/p/start/x", "pack/p/start/x");
        let mut got: Vec<std::path::PathBuf> = config_link_targets(&cfg)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        got.sort();
        let dots = dots.canonicalize().unwrap();
        let mut want = vec![
            dots.clone(),
            dots.join("themes"),
            dots.join("profiles"),
            dots.join("pack/p/start/x"),
        ];
        want.sort();
        assert_eq!(
            got, want,
            "init.lua's folder, each linked directory; not a linked file or a real one"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// word_separators' default holds a tab, which the settings panel drew
    /// as it was: a control character in a cell, which a debug build panics
    /// on (ratatui's cell_width) and a release build sends to the terminal.
    #[test]
    fn the_settings_panel_draws_no_control_character() {
        let mut a = app(None);
        a.screen = crate::layout::Rect::new(0, 0, 140, 60);
        a.run_action(Action::Settings);
        for _ in 0..3 {
            let rows = screen(&a);
            let bad: Vec<&String> = rows
                .iter()
                .filter(|r| r.chars().any(|c| c.is_control()))
                .collect();
            assert!(bad.is_empty(), "{bad:?}");
        }
    }

    /// An option the profile in use sets (card c485): the panel marks it,
    /// says the profile's value and that a saved value won't take, and
    /// does not preview an edit the profile would undo.
    #[test]
    fn the_settings_panel_says_what_the_profile_in_use_sets() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        let mut a = app(Some(
            r#"
            ranma.set { mouse_wheel_lines = 3 }
            ranma.profile("desk", { set = { mouse_wheel_lines = 9 } })
            "#,
        ));
        a.screen = crate::layout::Rect::new(0, 0, 160, 50);
        a.run_action("profile desk".parse().unwrap());
        assert_eq!(a.config.settings.mouse_wheel_lines, 9);
        a.run_action(Action::Settings);
        let st = a.settings.as_mut().unwrap();
        st.panel.sel = "mouse_wheel_lines".into();
        let e = st.panel.selected().unwrap().clone();
        assert_eq!(e.profile, Some(("desk".into(), toml::Value::Integer(9))));
        assert_eq!(e.mark(), crate::settings::PROFILE_MARK);
        let rows = screen(&a).join("\n");
        assert!(rows.contains("profile desk 9"), "{rows}");
        assert!(
            rows.contains("profile desk sets mouse_wheel_lines to 9; this is saved"),
            "{rows}"
        );
        // An edit is not shown live: the profile would put 9 back.
        a.settings_input(Event::Key(KeyEvent::new(
            KeyCode::Char('l'),
            KeyModifiers::NONE,
        )));
        let e = a
            .settings
            .as_ref()
            .unwrap()
            .panel
            .selected()
            .unwrap()
            .clone();
        assert!(e.unsaved(), "{e:?}");
        assert_eq!(a.config.settings.mouse_wheel_lines, 9);
        assert!(e.profile_note().unwrap().contains("saving this keeps it"));
        // Without the profile, nothing is said.
        a.settings = None;
        a.run_action("profile none".parse().unwrap());
        a.run_action(Action::Settings);
        let st = a.settings.as_mut().unwrap();
        st.panel.sel = "mouse_wheel_lines".into();
        let e = st.panel.selected().unwrap();
        assert_eq!(e.profile, None);
        assert_eq!(e.profile_note(), None);
    }

    /// Any edit in the panel builds the theme again: the profile's theme
    /// keys, and the file it is built over, are still over it.
    #[test]
    fn a_settings_edit_keeps_the_theme_of_the_profile_in_use() {
        use crate::theme::BarPosition;
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        let dir = crate::scratch::dir("settings-profile-theme");
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        for name in ["high", "other"] {
            std::fs::write(
                dir.join(format!("themes/{name}.toml")),
                "[bar]\nposition = \"top\"\n",
            )
            .unwrap();
        }
        let cfg = crate::config::load_from(
            Some(&dir),
            None,
            Some(
                r#"
                ranma.set { theme = "high", mouse_wheel_lines = 3 }
                ranma.profile("main", { theme = { bar = { position = "bottom" } } })
                ranma.profile("based", {
                  theme = { base = "other", bar = { position = "bottom" } },
                })
                "#,
            ),
        )
        .unwrap();
        let mut a = app(None);
        a.config = cfg;
        a.config_dir = Some(dir);
        a.screen = crate::layout::Rect::new(0, 0, 160, 50);
        let key = |a: &mut App, c: char| {
            a.settings_input(Event::Key(KeyEvent::new(
                KeyCode::Char(c),
                KeyModifiers::NONE,
            )));
        };
        for (profile, file) in [("main", "high"), ("based", "other")] {
            a.run_action(format!("profile {profile}").parse().unwrap());
            assert_eq!(a.config.theme.bar.position, BarPosition::Bottom);
            // One setting that is not the theme's, and one that is.
            for (opt, shown) in [("mouse_wheel_lines", 0), ("gaps.inner", 1)] {
                a.run_action(Action::Settings);
                a.settings.as_mut().unwrap().panel.sel = opt.into();
                let before = a.config.theme.clone();
                key(&mut a, 'l');
                let st = a.settings.as_ref().unwrap();
                assert!(st.panel.selected().unwrap().unsaved(), "{opt}");
                assert_eq!(st.panel.error, None, "{opt}");
                assert_eq!(a.config.theme.bar.position, BarPosition::Bottom, "{opt}");
                assert_eq!(a.config.theme.name, file, "{opt}");
                assert_eq!(a.config.theme != before, shown == 1, "{opt} is shown");
                a.settings = None;
                a.config.values.borrow_mut().layers.pending_set.clear();
                a.config.values.borrow_mut().layers.pending_theme.clear();
            }
        }
    }

    #[test]
    fn a_profiles_layout_wins_over_a_workspaces_own_until_it_goes() {
        let mut a = app(Some(
            r#"
            ranma.profile("mobile", { set = { layout = "monocle" } })
            ranma.profile("quiet", { bar = { center = {} } })
            ranma.on("driver_change", function(c)
              ranma.use_profile(c.mobile and "mobile" or nil)
            end)
            "#,
        ));
        for id in [1, 2, 3] {
            with_pane(&mut a, id);
        }
        a.run_action("workspace_layout master".parse().unwrap());
        assert_eq!(a.layout_here(), Layout::Master);
        assert!(a.snapshot().own_layout);
        // The phone takes the screen: monocle, though the workspace is pinned.
        a.driven_by(true, false);
        assert_eq!(a.layout_here(), Layout::Monocle);
        assert!(!a.snapshot().own_layout);
        assert_eq!(a.frame().views.len(), 1);
        // A pin made meanwhile is kept for later, and says so.
        a.run_action("workspace_layout scrolling".parse().unwrap());
        assert_eq!(a.layout_here(), Layout::Monocle);
        let status = a.status.clone().unwrap_or_default();
        assert!(status.contains("once profile `mobile` is off"), "{status}");
        // The desk again: the pin is back.
        a.driven_by(false, false);
        assert_eq!(a.layout_here(), Layout::Scrolling);
        // A profile that names no layout leaves the pin alone.
        a.run_action("profile quiet".parse().unwrap());
        assert_eq!(a.layout_here(), Layout::Scrolling);
        assert!(a.snapshot().own_layout);
    }

    #[test]
    fn monocle_shows_one_tile_and_the_rest_as_tabs() {
        let mut a = app(Some(
            r#"ranma.set { layout = "monocle" }
               ranma.profile("tile", { set = { layout = "dwindle" } })"#,
        ));
        for id in [1, 2, 3] {
            with_pane(&mut a, id);
        }
        a.workspaces
            .get_mut(&1)
            .unwrap()
            .floating
            .push((4, Rect::new(10, 5, 30, 8)));
        let tree_before = format!("{:?}", a.workspaces[&1].tree);
        a.focus(2);
        let f = a.frame();
        let tiles: Vec<_> = f
            .views
            .iter()
            .filter(|v| !v.floating)
            .map(|v| v.id)
            .collect();
        assert_eq!(tiles, vec![2], "one tile on screen");
        assert!(
            f.views.iter().any(|v| v.id == 4 && v.floating),
            "floats still float"
        );
        let area = a.workspace_area();
        let v = f.views.iter().find(|v| v.id == 2).unwrap();
        assert_eq!(
            v.outer, area,
            "the strip's row is the chrome's, not the pane's"
        );
        assert_eq!(f.tab_bars.len(), 1);
        assert_eq!(f.tab_bars[0].rect, Rect::new(0, 0, 80, 1));
        assert_eq!(area.y, 1);
        assert_eq!(f.tab_bars[0].tabs, vec![1, 2, 3, 4], "tiles, then floats");
        assert_eq!(f.tab_bars[0].active, 1);
        let hidden: Vec<_> = f.hidden.iter().map(|(id, r)| (*id, *r)).collect();
        assert!(
            hidden.iter().all(|(_, r)| *r == v.inner),
            "sized as if shown"
        );
        assert_eq!(hidden.len(), 2);
        // A float focused: the tile last focused stays on screen.
        a.focus(4);
        let f = a.frame();
        assert!(f.views.iter().any(|v| v.id == 2 && !v.floating));
        assert_eq!(f.tab_bars[0].active, 3);
        // Sideways is through the tabs, wrapping.
        a.run_action("focus right".parse().unwrap());
        assert_eq!(a.focused(), Some(1));
        a.run_action("focus prev".parse().unwrap());
        assert_eq!(a.focused(), Some(4));
        // The strip in the bar lists the same panes.
        let strip: Vec<_> = a
            .segment("pane_strip")
            .into_iter()
            .filter(|p| p.click.is_some())
            .collect();
        assert_eq!(strip.len(), 4);
        assert_eq!(strip[3].text, " ◇ shell ");
        assert_eq!(strip[3].style, Style::TabActive);
        assert_eq!(strip[0].click, Some(Click::Pane(1)));
        // Another layout gives the tiling back: the tree was never touched.
        a.run_action("profile tile".parse().unwrap());
        assert_eq!(format!("{:?}", a.workspaces[&1].tree), tree_before);
        assert!(a.frame().tab_bars.is_empty());
    }

    #[test]
    fn monocle_draws_no_strip_for_one_pane() {
        let mut a = app(Some(r#"ranma.set { layout = "monocle" }"#));
        with_pane(&mut a, 1);
        let f = a.frame();
        assert!(f.tab_bars.is_empty());
        assert_eq!(f.views[0].outer, a.workspace_area());
        assert!(a.segment("pane_strip").is_empty());
    }

    /// The mobile view as the handoff draws it: workspaces 1:zsh, 2:vps (four
    /// panes, current) and 3:ai, the scratchpad in use, a phone driving.
    fn phone(rows: u16) -> App {
        let mut a = app(Some(
            r#"
            ranma.toolbar("touch", {
              size = "large",
              buttons = {
                { "≡", "pane_menu", text = "menu" },
                { "+", "new_pane", text = "new" },
                { "◀", "focus prev", text = "prev" },
                { "▶", "focus next", text = "next" },
                { "⌃", "latch ctrl", text = "ctrl" },
                { "⎋", "send esc", text = "esc" },
                { "⊞", "workspace_switcher", text = "spaces" },
                { "✕", "close_pane", text = "close" },
              },
            })
            ranma.profile("mobile", {
              set = { layout = "monocle" },
              bar = { size = "large", left = { "mode", "workspaces" }, center = {}, right = {} },
              toolbars = { "touch" },
            })
            ranma.on("driver_change", function(c)
              ranma.use_profile(c.mobile and "mobile" or nil)
            end)
            "#,
        ));
        let mut id = 1;
        for (n, name, count) in [(1u8, "zsh", 1), (3, "ai", 1), (2, "vps", 4)] {
            a.switch_workspace(n);
            for _ in 0..count {
                with_pane_in(&mut a, n, id);
                id += 1;
            }
            a.rename_workspace(n, name);
        }
        a.focus(5);
        a.scratch.floating.push((99, Rect::new(5, 5, 20, 5)));
        a.handle(AppEvent::Input(Event::Resize(52, rows)));
        a.driven_by(true, true);
        a
    }

    fn with_pane_in(app: &mut App, n: u8, id: PaneId) {
        let ws = app.workspaces.entry(n).or_default();
        ws.tree
            .insert(id, ws.focused, None, crate::layout::Placement::Dwindle);
        ws.focused = Some(id);
    }

    /// The screen as text, each row trimmed at the end.
    fn screen(a: &App) -> Vec<String> {
        use ratatui::backend::TestBackend;
        let (w, h) = (a.screen.w, a.screen.h);
        let mut t = ratatui::Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| {
            crate::render::draw(f, a);
        })
        .unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < w {
                    let sym = buf[(x, y)].symbol();
                    row.push_str(sym);
                    x += (unicode_width::UnicodeWidthStr::width(sym) as u16).max(1);
                }
                row.trim_end().to_string()
            })
            .collect()
    }

    #[test]
    fn the_gap_beside_an_undrawn_edge_resizes() {
        let mut a = themed(
            "gap-edge",
            "[border]\nedges = [\"top\"]\n[gaps]\ninner = 1\nouter_horizontal = 0\nouter_vertical = 0\n",
            "",
        );
        with_pane_in(&mut a, 1, 1);
        with_pane_in(&mut a, 1, 2);
        let f = a.frame();
        let v1 = *f.views.iter().find(|v| v.id == 1).unwrap();
        // No side or bottom edge: the text runs to the outer rect's sides.
        assert_eq!(
            (v1.inner.x, v1.inner.right(), v1.inner.y),
            (v1.outer.x, v1.outer.right(), v1.outer.y + 1)
        );
        // The column of gap just right of pane 1 is its right edge's handle.
        let hit = a.border_hit(&f, v1.outer.right(), v1.outer.y + 2);
        assert!(
            matches!(
                hit,
                Some(drag::BorderHit::TileEdge {
                    id: 1,
                    split: crate::layout::Split::Horizontal
                })
            ),
            "the gap beside the undrawn edge"
        );
        // A press in pane 1's last column is its text, not a border.
        assert!(
            a.border_hit(&f, v1.outer.right() - 1, v1.outer.y + 2)
                .is_none()
        );
        // The top edge is drawn: it moves the tile, as always.
        assert!(matches!(
            a.border_hit(&f, v1.outer.x + 2, v1.outer.y),
            Some(drag::BorderHit::TileTitle { id: 1 })
        ));
    }

    /// A theme file in a fresh config directory, and an app using it.
    fn themed(tag: &str, theme: &str, user: &str) -> App {
        let dir = crate::scratch::dir(&format!("looks-{tag}"));
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(dir.join("themes").join("t.toml"), theme).unwrap();
        let src = format!("ranma.set {{ theme = \"t\" }}\n{user}");
        let config = crate::config::load_from(Some(&dir), None, Some(&src)).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        App::new(config, tx, 60, 6)
    }

    /// A role the theme in use lacks (card c486): the configuration loads,
    /// the module is drawn as normal, and one toast says so; a profile
    /// switch to a theme that has it takes the toast down.
    #[test]
    fn a_role_the_theme_lacks_draws_normal_with_one_warning() {
        let dir = std::env::temp_dir().join(format!("ranma-roles-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(dir.join("themes").join("plain.toml"), "").unwrap();
        std::fs::write(
            dir.join("themes").join("rich.toml"),
            "[roles.where]\nfg = \"#eeeeee\"\nbg = \"#222222\"\n",
        )
        .unwrap();
        let src = r#"
            ranma.set { theme = "plain" }
            ranma.module("a", { style = "where", render = function() return { text = "A", style = "where" } end })
            ranma.bar { left = { "a" }, center = {}, right = {} }
            ranma.profile("rich", { theme = { base = "rich" } })
        "#;
        let config = crate::config::load_from(Some(&dir), None, Some(src)).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 60, 6);
        a.report_plugin_failures();
        let said = |a: &App| {
            a.toast_layout()
                .iter()
                .filter(|(t, _, _)| t.text.contains("drawn as normal"))
                .map(|(t, _, _)| t.text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            said(&a),
            ["theme plain has no `[roles.where]`: a drawn as normal"]
        );
        a.render_state_modules();
        let pieces = a.bar_pieces(40);
        let p = pieces.iter().find(|(_, p)| p.text == "A").unwrap();
        assert_eq!(p.1.style, Style::Normal, "its own piece's style too");
        // Said again at the next load, not twice.
        a.report_plugin_failures();
        assert_eq!(said(&a).len(), 1);
        a.use_profile(Some("rich"));
        assert!(said(&a).is_empty(), "{:?}", said(&a));
        a.use_profile(None);
        assert_eq!(said(&a).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_group_is_one_pill_and_a_built_in_takes_a_style() {
        let mut a = themed(
            "groups",
            r##"
            [colors]
            separator = "#123456"
            [bar]
            module_left = "("
            module_right = ")"
            separator = " "
            group_separator = "|"
            [roles.sys]
            fg = "#eeeeee"
            bg = "#222222"
            separator = "#654321"
            "##,
            r#"
            ranma.module("a", { render = function() return "A" end })
            ranma.module("b", { render = function() return "B" end })
            ranma.module("session", { style = "sys" })
            ranma.bar { left = { { "a", "b", style = "sys" } }, center = {}, right = { "a" } }
            "#,
        );
        a.render_state_modules();
        let pieces = a.bar_pieces(40);
        let texts: Vec<&str> = pieces.iter().map(|(_, p)| p.text.as_str()).collect();
        // One pill round both, the group's separator inside, on its ground.
        assert!(texts.starts_with(&["(", "A", "|", "B", ")"]), "{texts:?}");
        let ground = Some(crate::theme::Color::Rgb(0x22, 0x22, 0x22));
        assert!(pieces[1..4].iter().all(|(_, p)| p.ground == ground));
        assert!(matches!(
            pieces[2].1.style,
            Style::GroupSep(Some(crate::theme::Color::Rgb(0x65, 0x43, 0x21)))
        ));
        assert_eq!(a.config.module_styles["session"], "sys");
        // Plain text on the pill is in the role's fg: the pill's text colour.
        let sys = |p: &Piece| matches!(p.style, Style::Role(r) if r.fg == Some(crate::theme::Color::Rgb(0xee, 0xee, 0xee)));
        assert!(
            sys(&pieces[1].1) && sys(&pieces[3].1),
            "{:?}",
            pieces[1].1.style
        );
        // Text a module styled itself keeps its own colour on the pill.
        let mut b = themed(
            "groups-own",
            "[roles.sys]\nfg = \"#eeeeee\"\nbg = \"#222222\"\n",
            r#"
            ranma.module("u", { render = function() return { text = "U", style = "urgent" } end })
            ranma.bar { left = { { "u", style = "sys" } }, center = {}, right = {} }
            "#,
        );
        b.render_state_modules();
        let u = b
            .bar_pieces(40)
            .into_iter()
            .find(|(_, p)| p.text == "U")
            .unwrap()
            .1;
        assert_eq!(u.style, Style::Urgent);
        assert_eq!(u.ground, Some(crate::theme::Color::Rgb(0x22, 0x22, 0x22)));
        // A role the theme lacks loads, for a module and a group: drawn as
        // normal, and the one warning names the role and who used it.
        let dir = std::env::temp_dir().join(format!("ranma-groups-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (src, who) in [
            (
                r#"ranma.module("cpu", { style = "nope" }) ranma.bar { right = { "cpu" } }"#,
                "cpu",
            ),
            (
                r#"ranma.bar { left = { { "mode", style = "nope" } } }"#,
                "group mode",
            ),
        ] {
            let cfg = crate::config::load_from(Some(&dir), None, Some(src)).unwrap();
            let w = cfg.role_warning().unwrap();
            assert!(w.contains("has no `[roles.nope]`"), "{w}");
            assert!(w.ends_with(&format!("{who} drawn as normal")), "{w}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arrows_join_a_sides_pills_in_their_grounds() {
        let mut a = themed(
            "arrows",
            r##"
            [colors]
            mode_bg = "#ff0000"
            [bar]
            join = "arrows"
            [bar.left]
            arrow = ">"
            [bar.right]
            arrow = "<"
            [roles.one]
            fg = "#eeeeee"
            bg = "#111111"
            [roles.two]
            fg = "#eeeeee"
            bg = "#222222"
            "##,
            r#"
            ranma.module("a", { render = function() return "A" end, style = "one" })
            ranma.module("b", { render = function() return "B" end, style = "two" })
            ranma.bar { left = { "mode", "a", "b" }, center = {}, right = { "a", "b" } }
            "#,
        );
        use crate::theme::Color as C;
        let (one, two) = (
            Some(C::Rgb(0x11, 0x11, 0x11)),
            Some(C::Rgb(0x22, 0x22, 0x22)),
        );
        a.mode = Mode::Wm;
        a.render_state_modules();
        let pieces = a.bar_pieces(60);
        let arrows: Vec<(&str, Style)> = pieces
            .iter()
            .filter(|(_, p)| matches!(p.style, Style::Arrow(..)))
            .map(|(_, p)| (p.text.as_str(), p.style))
            .collect();
        let red = Some(C::Rgb(0xff, 0, 0));
        assert_eq!(
            arrows,
            vec![
                // Left: out of the mode chip's ground (B2), into one, into
                // two, and onto the bar.
                (">", Style::Arrow(red, one)),
                (">", Style::Arrow(one, two)),
                (">", Style::Arrow(two, None)),
                // Right: pointing back, each in its pill's ground over the
                // one before (the bar's, first).
                ("<", Style::Arrow(one, None)),
                ("<", Style::Arrow(two, one)),
            ]
        );
        // No caps where pills abut.
        assert!(
            !pieces
                .iter()
                .any(|(_, p)| matches!(p.style, Style::Cap | Style::RoleCap(_)))
        );
    }

    #[test]
    fn workspaces_take_a_format_per_state_and_show_n() {
        let mut a = themed(
            "ws-states",
            r##"
            [colors]
            ws_hover_bg = "#123456"
            [bar]
            workspace_format = " o "
            workspace_current_format = " @ "
            workspace_empty_format = " . "
            workspace_urgent_format = " ! "
            "##,
            r#"
            ranma.module("workspaces", { show = 4 })
            ranma.bar { left = { "workspaces" }, center = {}, right = { "message" } }
            "#,
        );
        with_pane_in(&mut a, 1, 1);
        with_pane_in(&mut a, 2, 2);
        a.ws_mut(2).urgent = true;
        a.current = 1;
        let row: String = a
            .segment("workspaces")
            .iter()
            .map(|p| p.text.clone())
            .collect();
        // 1 current, 2 urgent, 3 and 4 empty but shown: show = 4.
        assert_eq!(row, " @  !  .  . ");
        // The pointer on workspace 3: hovered, its format kept.
        let bar = a.bar_rect().unwrap();
        let x = a
            .bar_pieces(bar.w)
            .iter()
            .find(|(_, p)| p.click == Some(Click::Workspace(3)))
            .map(|(x, _)| bar.x + x)
            .unwrap();
        a.track_bar_hover(x, bar.y);
        assert_eq!(a.bar_hover, Some(BarHover::Workspace(3)));
        let ws = a.segment("workspaces");
        assert!(ws.iter().any(|p| p.hover && p.text == " . "));
        // A message goes where `message` is, and the centre stays.
        a.status = Some("hello".into());
        let pieces = a.bar_pieces(bar.w);
        let hello = pieces.iter().find(|(_, p)| p.text == "hello").unwrap();
        assert!(hello.0 > bar.w / 2, "on the right");
        // show takes all, occupied, or a number; nothing else.
        let err = |src: &str| {
            format!(
                "{:#}",
                crate::config::load_from(None, None, Some(src)).unwrap_err()
            )
        };
        assert!(err(r#"ranma.module("workspaces", { show = 0 })"#).contains("1-99"));
        assert!(err(r#"ranma.module("workspaces", { show = "some" })"#).contains("1-99"));
    }

    #[test]
    fn a_module_takes_its_hover_style_under_the_pointer() {
        let mut a = app(Some(
            r#"
            ranma.module("clock", { render = function() return "12:00" end, hover_style = "urgent" })
            ranma.bar { left = {}, center = {}, right = { "clock" } }
            "#,
        ));
        a.render_state_modules();
        let bar = a.bar_rect().unwrap();
        let (x, p) = a
            .bar_pieces(bar.w)
            .into_iter()
            .find(|(_, p)| p.text == "12:00")
            .unwrap();
        assert_eq!(p.style, Style::Normal);
        a.track_bar_hover(bar.x + x, bar.y);
        assert_eq!(a.bar_hover, Some(BarHover::Module("clock".into())));
        let p = a
            .bar_pieces(bar.w)
            .into_iter()
            .find(|(_, p)| p.text == "12:00")
            .unwrap()
            .1;
        assert_eq!(p.style, Style::Urgent);
    }

    #[test]
    fn the_centre_keeps_its_floor_before_the_sides_share() {
        let mut a = app(Some(
            r#"
            ranma.module("long", { render = function() return string.rep("x", 70) end })
            ranma.module("mid", { render = function() return "MIDDLE" end })
            ranma.bar { left = { "long" }, center = { "mid" }, right = {}, center_min = 6 }
            "#,
        ));
        a.render_state_modules();
        let row: String = a
            .bar_pieces(40)
            .iter()
            .map(|(_, p)| p.text.clone())
            .collect();
        assert!(row.contains("MIDDLE"), "{row}");
        assert!(row.contains('…'), "the left is cut instead: {row}");
    }

    /// An error in the bar opens the log, where it is in full: a module
    /// that failed, and a message an error put there. Other messages do not.
    #[test]
    fn an_error_in_the_bar_opens_the_log_when_clicked() {
        let mut a = app(Some(
            r#"
            ranma.module("bad", { render = function() error("boom") end })
            ranma.bar { left = { "bad" }, center = { "message" }, right = {} }
            "#,
        ));
        a.render_state_modules();
        let pieces = a.bar_pieces(80);
        let bad = pieces.iter().find(|(_, p)| p.text == "bad: error").unwrap();
        assert_eq!(bad.1.click, Some(Click::Logs));
        let msg = pieces
            .iter()
            .find(|(_, p)| p.text.starts_with("lua: "))
            .expect("the error's message");
        assert_eq!(msg.1.click, Some(Click::Logs));
        assert!(msg.1.text.contains("boom"), "{}", msg.1.text);
        // A message of another kind is not a way into the log.
        a.status = Some("hello".into());
        let hello = a
            .bar_pieces(80)
            .into_iter()
            .find(|(_, p)| p.text == "hello")
            .unwrap();
        assert_eq!(hello.1.click, None);
        assert_eq!("logs".parse::<Action>().unwrap(), Action::Logs);
        assert_eq!(Action::Logs.to_string(), "logs");
    }

    /// Started on the built-in defaults because init.lua did not load: an
    /// urgent toast says so, and a configuration that loads dismisses it
    /// (card c470).
    #[test]
    fn a_config_that_did_not_load_at_start_is_said() {
        let mut config = crate::config::load_from(None, None, None).unwrap();
        config.load_error = Some("init.lua:31: boom".into());
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        let said = |a: &App| {
            a.toasts
                .layout(crate::layout::Rect::new(0, 0, 200, 50), 0)
                .iter()
                .any(|(_, _, lines)| {
                    lines
                        .iter()
                        .map(|l| l.text.as_str())
                        .collect::<String>()
                        .contains("built-in defaults")
                })
        };
        assert!(said(&a));
        a.config.load_error = None;
        a.report_plugin_failures();
        assert!(!said(&a), "a config that loads takes it away");
    }

    /// The bar as one line of text, each piece where it is placed.
    fn bar_line(a: &App, cols: u16) -> String {
        let mut line = vec![' '; cols as usize];
        for (x, p) in a.bar_pieces(cols) {
            for (at, ch) in (x as usize..).zip(p.text.chars()) {
                if at < line.len() {
                    line[at] = ch;
                }
            }
        }
        line.into_iter().collect::<String>().trim_end().to_string()
    }

    /// Modules A, B, C and an empty E, for the `separator` module's tests.
    const RULE_MODULES: &str = r#"
        ranma.module("a", { render = function() return "A" end })
        ranma.module("b", { render = function() return "B" end })
        ranma.module("c", { render = function() return "C" end })
        ranma.module("e", { render = function() return "" end })
    "#;

    /// The `separator` module (card c499): its text where it is listed, in
    /// the separator's colour and attributes, the theme's `bar.separator`
    /// not drawn on either side of it; its own text from `ranma.module`.
    #[test]
    fn a_separator_module_draws_a_rule_where_it_is_listed() {
        let theme = "[colors]\nseparator = \"#123456\"\n[styles]\nseparator = [\"bold\"]\n[bar]\nseparator = \" · \"\n";
        let mut a = themed(
            "rule",
            theme,
            &format!(
                r#"{RULE_MODULES}
                ranma.bar {{ left = {{ "a", "separator", "b", "c" }}, center = {{}}, right = {{ "c", "b", "separator", "a" }} }}"#
            ),
        );
        a.render_state_modules();
        assert_eq!(
            bar_line(&a, 30),
            format!("A│B · C{}C · B│A", " ".repeat(16))
        );
        let rule = a
            .bar_pieces(30)
            .into_iter()
            .find(|(_, p)| p.text == "│")
            .unwrap()
            .1;
        assert_eq!(rule.style, Style::Separator, "the separator's colour");
        assert!(!rule.boxed, "on the bar's ground, no pill of its own");
        assert!(
            bar::is_rule(&a.segment("separator")),
            "asked for by name too"
        );
        // Drawn in `colors.separator` and `styles.separator`.
        let buf = {
            use ratatui::backend::TestBackend;
            let (w, h) = (a.screen.w, a.screen.h);
            let mut t = ratatui::Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| {
                crate::render::draw(f, &a);
            })
            .unwrap();
            t.backend().buffer().clone()
        };
        let area = *buf.area();
        let cell = (area.x..area.x + area.width)
            .flat_map(|x| (area.y..area.y + area.height).map(move |y| (x, y)))
            .map(|(x, y)| &buf[(x, y)])
            .find(|c| c.symbol() == "│" && c.fg == ratatui::style::Color::Rgb(0x12, 0x34, 0x56))
            .expect("the rule, in colors.separator");
        assert!(cell.modifier.contains(ratatui::style::Modifier::BOLD));

        let mut a = themed(
            "rule-text",
            theme,
            &format!(
                r#"{RULE_MODULES}
                ranma.module("separator", {{ text = " | " }})
                ranma.bar {{ left = {{ "a", "separator", "b" }}, center = {{}}, right = {{}} }}"#
            ),
        );
        a.render_state_modules();
        assert_eq!(bar_line(&a, 30), "A | B");
    }

    /// It shows only between two modules that show: at an edge, beside
    /// another, or where the modules beside it show nothing, it is hidden;
    /// several in a row are one. On each side and in the centre.
    #[test]
    fn a_separator_module_never_dangles() {
        let mut a = themed(
            "rule-dangle",
            "[bar]\nseparator = \" \"\n",
            &format!(
                r#"{RULE_MODULES}
                ranma.bar {{
                  left = {{ "separator", "a", "separator", "separator", "e", "separator", "b", "separator" }},
                  center = {{ "separator", "c", "separator", "e" }},
                  right = {{ "e", "separator", "separator" }},
                }}"#
            ),
        );
        a.render_state_modules();
        let line = bar_line(&a, 21);
        assert_eq!(line, format!("A│B{}C", " ".repeat(7)), "{line:?}");
        assert_eq!(line.matches('│').count(), 1);
    }

    /// In a group, the rule is its role's separator colour on the group's
    /// ground, in place of `bar.group_separator`, and only between members
    /// that show.
    #[test]
    fn a_separator_module_in_a_group_stands_on_its_ground() {
        let mut a = themed(
            "rule-group",
            r##"
            [bar]
            module_left = "("
            module_right = ")"
            separator = " "
            group_separator = "+"
            [roles.sys]
            fg = "#eeeeee"
            bg = "#222222"
            separator = "#654321"
            "##,
            &format!(
                r#"{RULE_MODULES}
                ranma.bar {{
                  left = {{ {{ "a", "separator", "b", "c", style = "sys" }} }},
                  center = {{}},
                  right = {{ {{ "separator", "e", "a", "separator", "separator" }}, {{ "separator", "e" }} }},
                }}"#
            ),
        );
        a.render_state_modules();
        let pieces = a.bar_pieces(40);
        let texts: Vec<&str> = pieces.iter().map(|(_, p)| p.text.as_str()).collect();
        assert!(
            texts.starts_with(&["(", "A", "│", "B", "+", "C", ")"]),
            "{texts:?}"
        );
        let rule = &pieces[2].1;
        assert_eq!(
            rule.style,
            Style::GroupSep(Some(crate::theme::Color::Rgb(0x65, 0x43, 0x21)))
        );
        assert_eq!(
            rule.ground,
            Some(crate::theme::Color::Rgb(0x22, 0x22, 0x22))
        );
        assert!(rule.boxed, "on the group's ground");
        // The right: a group of one that shows, its rules hidden, and a
        // group with nothing to show beside its rule takes no room.
        assert_eq!(bar_line(&a, 40), format!("(A│B+C){}(A)", " ".repeat(30)));
    }

    /// Never cut on its own by priority: it goes with its neighbours. On the
    /// large bar too, where a group's members give way one by one.
    #[test]
    fn a_separator_module_goes_with_its_neighbours() {
        let mut a = app(Some(&format!(
            r#"{RULE_MODULES}
            ranma.module("b", {{ priority = 10, render = function() return "BBBBBBBB" end }})
            ranma.bar {{ left = {{ "a", "separator", "b" }}, center = {{}}, right = {{ "c" }} }}"#
        )));
        a.render_state_modules();
        assert_eq!(bar_line(&a, 20), format!("A│BBBBBBBB{}C", " ".repeat(9)));
        assert_eq!(bar_line(&a, 8), "A      C", "B goes, and its rule with it");

        // The large bar: a column of air either side, the group ungrouped.
        let mut a = app(Some(&format!(
            r#"{RULE_MODULES}
            ranma.bar {{ size = "large", left = {{ "a", "separator", "b" }}, center = {{}},
              right = {{ {{ "c", "separator", "a", priority = 5 }}, "b" }} }}"#
        )));
        a.render_state_modules();
        assert_eq!(a.chrome().bar_size, crate::toolbar::Size::Large);
        assert_eq!(bar_line(&a, 30), format!("A │ B{}C │ A B", " ".repeat(18)));
        // Narrow: the group's members go, each at the group's priority,
        // and the rule between them with them, never on its own.
        assert_eq!(bar_line(&a, 8), "A │ B  B");
    }

    /// With `join = "arrows"` a rule breaks the run of pills: an arrow onto
    /// the bar's ground before it, one off it after.
    #[test]
    fn a_separator_module_breaks_a_run_of_arrows() {
        let mut a = themed(
            "rule-arrows",
            "[colors]\nmodule_bg = \"#222222\"\n[bar]\njoin = \"arrows\"\n[bar.left]\narrow = \">\"\n",
            &format!(
                r#"{RULE_MODULES}
                ranma.bar {{ left = {{ "a", "separator", "b" }}, center = {{}}, right = {{}} }}"#
            ),
        );
        a.render_state_modules();
        let pieces: Vec<(String, Style)> = a
            .bar_pieces(30)
            .into_iter()
            .map(|(_, p)| (p.text, p.style))
            .collect();
        let ground = Some(crate::theme::Color::Rgb(0x22, 0x22, 0x22));
        let at = pieces.iter().position(|(t, _)| t == "│").unwrap();
        assert_eq!(pieces[at - 1], (">".into(), Style::Arrow(ground, None)));
        assert_eq!(pieces[at].1, Style::Separator);
        assert_eq!(pieces[at + 1], (">".into(), Style::Arrow(None, ground)));
    }

    #[test]
    fn the_lowest_priority_module_goes_whole_before_anything_is_cut() {
        let mut a = app(Some(
            r#"
            ranma.module("a", { priority = 60, render = function() return "AAAAAAAAAA" end })
            ranma.module("b", { priority = 20, render = function() return "BBBBBBBBBB" end })
            ranma.module("c", { render = function() return "CCCCCCCCCC" end })
            ranma.module("d", { render = function() return "DDDDDDDDDD" end })
            ranma.module("e", { priority = 40, render = function() return "EEEEEEEEEE" end })
            ranma.bar { left = { "a", "b" }, center = { "c" }, right = { { "d", "e", priority = 10 } } }
            "#,
        ));
        a.render_state_modules();
        let row = |cols| -> String {
            a.bar_pieces(cols)
                .iter()
                .map(|(_, p)| p.text.clone())
                .collect()
        };
        let wide = row(120);
        assert!(
            ["AAA", "BBB", "CCC", "DDD", "EEE"]
                .iter()
                .all(|m| wide.contains(m)),
            "{wide}"
        );
        // The group (10) goes first, whole, though it is on the right.
        let r = row(45);
        assert!(!r.contains('D') && !r.contains('E'), "{r}");
        assert!(r.contains("BBBBBBBBBB") && !r.contains('…'), "{r}");
        // Then b (20); c has none and is never dropped.
        let r = row(25);
        assert!(
            r.contains("AAAAAAAAAA") && r.contains("CCCCCCCCCC") && !r.contains('B'),
            "{r}"
        );
        // With nothing left to drop, what remains is cut as before.
        let r = row(8);
        assert!(r.contains('…'), "{r}");
    }

    #[test]
    fn a_modules_text_is_held_between_its_min_and_max_width() {
        let mut a = app(Some(
            r#"
            ranma.module("long", { max_width = "25%", render = function() return string.rep("x", 70) end })
            ranma.module("short", { min_width = 6, max_width = 40, render = function() return "ab" end })
            ranma.bar { left = { "long" }, center = {}, right = { "short" } }
            "#,
        ));
        a.render_state_modules();
        let pieces = a.bar_pieces(80);
        let width = |m: &str| -> usize {
            use unicode_width::UnicodeWidthStr;
            pieces
                .iter()
                .filter(|(_, p)| p.module.as_deref() == Some(m))
                .map(|(_, p)| p.text.width())
                .sum()
        };
        assert_eq!(width("long"), 20, "a quarter of 80");
        assert_eq!(width("short"), 6, "padded to its minimum");
        let row: String = pieces.iter().map(|(_, p)| p.text.clone()).collect();
        assert!(row.contains("x…"), "{row}");
    }

    #[test]
    fn a_module_in_a_role_with_a_ground_is_a_pill_of_that_ground() {
        let a = themed(
            "role-pill",
            r##"
            [colors]
            module_bg = "#313244"
            [bar]
            module_left = "("
            module_right = ")"
            [roles.git]
            fg = "#eeeeee"
            bg = "#a6e3a1"
            left = "<"
            right = ">"
            padding_left = 1
            [roles.plain]
            fg = "#eeeeee"
            "##,
            r#"
            ranma.module("git", { render = function() return { text = "main", style = "git" } end })
            ranma.module("calm", { render = function() return { text = "x", style = "plain" } end })
            ranma.bar { left = { "git", "calm" }, center = {}, right = {} }
            "#,
        );
        let mut a = a;
        a.render_state_modules();
        let pieces = a.bar_pieces(60);
        let texts: Vec<&str> = pieces.iter().map(|(_, p)| p.text.as_str()).collect();
        // Its own caps and blank; the role without a ground keeps the bar's.
        assert!(texts.starts_with(&["<", " ", "main", ">"]), "{texts:?}");
        assert!(texts.contains(&"("), "{texts:?}");
        let cap = &pieces[0].1;
        assert!(matches!(cap.style, Style::RoleCap(r) if r.bg.is_some()));
        assert!(
            matches!(pieces[1].1.style, Style::Role(_)),
            "the blank on the role's ground"
        );
    }

    #[test]
    fn workspaces_follow_their_formats_and_modules_sit_between_caps() {
        let mut a = themed(
            "bar",
            r##"
            [colors]
            module_bg = "#313244"
            [bar]
            workspace_format = "<{n}[ {name}]>"
            workspace_current_format = "[[{n}]]"
            module_left = "("
            module_right = ")"
            separator = " "
            "##,
            r#"ranma.bar { left = { "workspaces" }, center = {}, right = { "panes" } }"#,
        );
        with_pane_in(&mut a, 1, 1);
        with_pane_in(&mut a, 2, 2);
        a.rename_workspace(2, "logs");
        let bar = screen(&a).pop().unwrap();
        assert!(bar.starts_with("([1]<2 logs>)"), "{bar:?}");
        // `panes` counts running panes; these have no PTY behind them.
        assert!(bar.ends_with("(0)"), "{bar:?}");
        // The ground is the module's, the caps are its colour on the bar's.
        let pieces = a.bar_pieces(60);
        let cap = pieces.iter().find(|(_, p)| p.text == "(").unwrap();
        assert_eq!(cap.1.style, Style::Cap);
        assert!(
            pieces
                .iter()
                .filter(|(_, p)| p.text.contains('2'))
                .all(|(_, p)| p.boxed)
        );
    }

    /// Section 03, keyboard closed, row for row where the mock's rows are
    /// ranma's. The mock's bar opens with a dim ⧉ that ranma shows only while
    /// keys go to a ranma inside (DESIGN.md, "A mobile view", departures), so
    /// the bar here starts where the mock's workspaces do.
    #[test]
    fn the_phone_matches_the_handoff() {
        let a = phone(34);
        assert_eq!(a.config.profile.as_deref(), Some("mobile"));
        let s = screen(&a);
        let names: Vec<usize> = s[1].match_indices("shell").map(|(i, _)| i).collect();
        assert_eq!(
            names,
            vec![1, 14, 27, 40],
            "the strip's chips, as stripLarge lays them"
        );
        assert_eq!(s[0], "");
        assert_eq!(s[29], " 1:zsh   2:vps   3:ai    S");
        assert_eq!(s[28], "");
        assert_eq!(s[32], "  ≡     +      ◀     ▶      ⌃      ⎋     ⊞      ✕");
        // The desk takes the screen back: the base again, no toolbar.
        let mut a = a;
        a.handle(AppEvent::Input(Event::Resize(200, 50)));
        a.driven_by(false, false);
        assert_eq!(a.config.profile, None);
        assert!(a.shown_toolbars().is_empty());
        assert!(a.frame().tab_bars.is_empty());
    }

    /// Section 03, Gboard open: one bar row with the strip's chips in it and
    /// only the current workspace named; no border; the toolbar still large.
    #[test]
    fn the_phone_with_the_keyboard_open_matches_the_handoff() {
        let a = phone(18);
        let s = screen(&a);
        assert_eq!(s[14], " 1  2:vps  3  S    shell   shell   shell   shell");
        assert_eq!(s[16], "  ≡     +      ◀     ▶      ⌃      ⎋     ⊞      ✕");
        assert_eq!(a.frameless(), Some(5), "the pane on screen has no border");
        assert!(a.frame().tab_bars.is_empty(), "the strip is in the bar");
    }

    /// Section 09: phone landscape. The toolbar sits beside the bar, the
    /// strip's chips between them, and the pane keeps 19 rows and its border.
    #[test]
    fn landscape_matches_the_handoff() {
        let mut a = phone(22);
        a.config.toolbars[0].1.position = crate::toolbar::Position::Beside;
        a.handle(AppEvent::Input(Event::Resize(110, 22)));
        let s = screen(&a);
        let row: Vec<char> = s[20].chars().collect();
        let symbols: String = [65, 71, 77, 83, 89, 95, 101, 107]
            .iter()
            .map(|x| row[*x])
            .collect();
        assert_eq!(symbols, "≡+◀▶⌃⎋⊞✕", "{:?}", s[20]);
        assert!(
            s[20].starts_with(" 1:zsh   2:vps   3:ai    S    shell"),
            "{:?}",
            s[20]
        );
        let chips: Vec<usize> = s[20].match_indices("shell").map(|(i, _)| i).collect();
        assert_eq!(chips.len(), 4, "the strip's chips, in the bar");
        assert!(chips[3] + 6 < 63, "left of the toolbar");
        assert_eq!(a.workspace_area(), Rect::new(0, 0, 110, 19));
        assert_eq!(a.frameless(), None);
    }

    fn tap(a: &mut App, x: u16, y: u16) {
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            a.handle(AppEvent::Input(Event::Mouse(MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: crossterm::event::KeyModifiers::NONE,
            })));
        }
        a.expire_press(Instant::now() + Duration::from_secs(1));
    }

    /// Section 07: the pane menu as a sheet rising from the toolbar, at 34
    /// rows and with the keyboard open (MOBILE_VIEW_MOCK.txt, menu34, menu18).
    #[test]
    fn the_pane_menu_is_a_sheet_on_a_phone() {
        let mut a = phone(34);
        tap(&mut a, 2, 32);
        assert_eq!(a.sheet_layout().unwrap().outer, Rect::new(0, 4, 52, 27));
        assert_eq!(
            a.button_state("touch", crate::toolbar::Slot::Button(0)),
            ButtonState::Active,
            "the button whose sheet is open"
        );
        let s = screen(&a);
        let rows = [
            (5, "│                                                  │"),
            (7, "│  Float                   Fullscreen              │"),
            (11, "│  Group                   Swap with master        │"),
            (15, "│  Synced input            Links on screen         │"),
            (19, "│  Copy mode               Rename                  │"),
            (23, "│  Move to an empty wor…   Move to the scratchpad  │"),
            (27, "│  Close                                           │"),
            (30, "╰──────────────────────────────────────────────────╯"),
        ];
        for (y, want) in rows {
            assert_eq!(s[y], want, "row {y}");
        }
        // Its button again closes it.
        tap(&mut a, 2, 32);
        assert!(a.picker.is_none());

        let mut a = phone(18);
        tap(&mut a, 2, 16);
        assert_eq!(a.sheet_layout().unwrap().outer, Rect::new(0, 1, 52, 14));
        let s = screen(&a);
        assert_eq!(s[4], "│  Float                   Fullscreen              │");
        assert_eq!(
            s[12],
            "│  Synced input            Links on screen         │"
        );
        assert_eq!(
            s[14],
            "╰─────────────────────────────────────── ▾ 5 more ─╯"
        );
        // Swiped up, the rest show; tapped outside, it closes.
        a.handle(AppEvent::Input(Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 10,
            row: 8,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })));
        assert_eq!(
            screen(&a)[4],
            "│  Group                   Swap with master        │"
        );
        tap(&mut a, 10, 0);
        assert!(a.picker.is_none());
    }

    /// Section 07: the workspace switcher, with its counts, the current one
    /// marked, and a typed name offering a new workspace.
    #[test]
    fn the_workspace_switcher_is_a_sheet_on_a_phone() {
        let mut a = phone(34);
        tap(&mut a, 44, 32);
        assert_eq!(a.sheet_layout().unwrap().outer, Rect::new(0, 15, 52, 16));
        let s = screen(&a);
        assert_eq!(
            s[16],
            "│>  type to filter                                 │"
        );
        assert_eq!(
            s[19],
            "│    1:zsh        1 pane   ● 2:vps        4 panes  │"
        );
        assert_eq!(
            s[23],
            "│    3:ai         1 pane     S scratchpad  1 pane  │"
        );
        assert_eq!(
            s[27],
            "│    + new workspace                               │"
        );
        // A tap on a face goes there.
        tap(&mut a, 10, 23);
        assert_eq!(a.current, 3);
        assert!(a.picker.is_none());

        let mut a = phone(18);
        a.run_action(Action::WorkspaceSwitcher);
        for c in "notes".chars() {
            a.handle(AppEvent::Input(Event::Key(KeyEvent::new(
                crossterm::event::KeyCode::Char(c),
                crossterm::event::KeyModifiers::NONE,
            ))));
        }
        let l = a.sheet_layout().unwrap();
        assert_eq!(l.faces.len(), 1);
        assert_eq!(
            screen(&a)[l.faces[0].1.y as usize + 1],
            "│  new workspace: notes                            │"
        );
        a.handle(AppEvent::Input(Event::Key(KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        ))));
        assert_eq!(a.workspaces[&a.current].name.as_deref(), Some("notes"));
    }

    /// Section 08: Ctrl latched shows in the mode slot and on its button,
    /// goes with the next key only, and belongs to the terminal that latched.
    #[test]
    fn a_latched_ctrl_shows_and_goes_with_the_next_key() {
        let mut a = phone(34);
        let tap = |a: &mut App, x: u16, y: u16| {
            for kind in [
                MouseEventKind::Down(MouseButton::Left),
                MouseEventKind::Up(MouseButton::Left),
            ] {
                a.handle(AppEvent::Input(Event::Mouse(MouseEvent {
                    kind,
                    column: x,
                    row: y,
                    modifiers: crossterm::event::KeyModifiers::NONE,
                })));
            }
        };
        // The fifth face, ⌃, over its gap column too.
        tap(&mut a, 31, 32);
        assert_eq!(a.latch_label().as_deref(), Some("CTRL"));
        assert_eq!(
            a.button_state("touch", crate::toolbar::Slot::Button(4)),
            ButtonState::Pressed,
            "held a moment after the release"
        );
        a.expire_press(Instant::now() + Duration::from_secs(1));
        assert_eq!(
            a.button_state("touch", crate::toolbar::Slot::Button(4)),
            ButtonState::Latched
        );
        let s = screen(&a);
        // The mock's p34ctrl bar row, exactly (CTRL takes the ⧉ slot).
        assert_eq!(s[29], " CTRL   1:zsh   2:vps   3:ai    S");
        // The desk types: its keys are not the phone's Ctrl.
        a.driven_by(false, false);
        assert_eq!(a.latch_label(), None);
    }

    fn uploading(a: &mut App, id: u64) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        a.paste_seq = id;
        a.pending_pastes.push(super::paste::PendingPaste {
            id,
            pane: 1,
            fallback: "/home/me/a.png".into(),
            held: Vec::new(),
            cancel: cancel.clone(),
            meter: Default::default(),
            toast: None,
            host: None,
        });
        cancel
    }

    fn press(a: &mut App, code: crossterm::event::KeyCode) {
        a.handle(AppEvent::Input(Event::Key(KeyEvent::new(
            code,
            crossterm::event::KeyModifiers::NONE,
        ))));
    }

    /// Keys typed while a paste uploads wait for it, so they cannot land
    /// before its path; an answer for an earlier paste is dropped.
    #[test]
    fn keys_typed_during_an_upload_wait_for_it() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        uploading(&mut a, 7);
        press(&mut a, crossterm::event::KeyCode::Char('x'));
        a.handle(AppEvent::Input(Event::Paste("more".into())));
        assert_eq!(a.pending_pastes[0].held.len(), 2);
        a.handle(AppEvent::Pasted {
            id: 6,
            result: Ok("/tmp/old.png".into()),
        });
        assert!(
            !a.pending_pastes.is_empty(),
            "a late answer is not this paste's"
        );
        a.handle(AppEvent::Pasted {
            id: 7,
            result: Ok("/tmp/ranma-paste-1000/f.png".into()),
        });
        assert!(a.pending_pastes.is_empty());
        assert!(a.toasts.is_empty(), "nothing to say when it worked");
    }

    /// The report carries the current workspace's panes, as the strip
    /// names them, for an outer's `pane_strip`.
    #[test]
    fn the_report_carries_the_strip() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        with_pane(&mut a, 2);
        let r = a.own_report();
        let got: Vec<_> = r
            .panes
            .iter()
            .map(|c| (c.label.as_str(), c.focused))
            .collect();
        assert_eq!(got, [("shell", false), ("shell", true)]);
    }

    /// Esc cancels an upload: the thread is told, and the paste is typed as
    /// it came, with a toast saying why.
    #[test]
    fn esc_cancels_an_upload() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        let cancel = uploading(&mut a, 1);
        press(&mut a, crossterm::event::KeyCode::Esc);
        assert!(a.pending_pastes.is_empty());
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!a.toasts.is_empty());
        // The thread's answer, arriving after, changes nothing.
        a.handle(AppEvent::Pasted {
            id: 1,
            result: Ok("/tmp/x.png".into()),
        });
        assert!(a.pending_pastes.is_empty());
    }

    /// Under an outer of protocol 1 the unfocused inner draws its bar over its
    /// bottom row, as it always did, and reports in version 1, the only one
    /// that outer reads. A newer outer labels its border instead, so the inner
    /// draws no bar, focused or not.
    #[test]
    fn the_inner_bar_follows_what_the_outer_speaks() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.set_outer(Some(1));
        assert!(a.bar_yielded());
        a.host_focused = false;
        assert!(a.bar_overlaid(), "a version-1 outer shows nothing for it");
        assert!(a.bar_rect().is_some());
        assert_eq!(a.own_report().v, 1);

        a.set_outer(Some(crate::nestbar::PROTOCOL));
        a.host_focused = false;
        assert!(!a.bar_overlaid(), "the outer labels the border instead");
        assert_eq!(a.bar_rect(), None);
        assert_eq!(a.own_report().v, crate::nestbar::PROTOCOL);

        // An answer this build does not speak is no outer at all.
        a.set_outer(Some(crate::nestbar::PROTOCOL + 1));
        assert!(!a.bar_yielded());
        assert!(a.bar_rect().is_some());
    }

    /// `theme_colors = "outer"` draws with the colours the outer sent at
    /// attach, and the theme's own again when a terminal without them
    /// attaches; the default, `"own"`, never takes them.
    #[test]
    fn the_outers_colours_are_taken_only_when_asked_for() {
        use crate::theme::Color;
        let mut theirs = app(None).config.theme.colors;
        theirs.border_active = Color::Rgb(9, 8, 7);
        let wire = serde_json::to_value(&theirs).unwrap().as_object().cloned();

        let mut own = app(None);
        let mine = own.config.theme.colors.border_active;
        own.set_outer_colors(wire.clone());
        assert_eq!(own.config.theme.colors.border_active, mine);

        let mut a = app(Some("ranma.set { theme_colors = 'outer' }"));
        a.set_outer_colors(wire.clone());
        assert_eq!(a.config.theme.colors.border_active, Color::Rgb(9, 8, 7));
        // What this ranma tells a ranma inside it is what it draws with.
        let sent = crate::nestbar::colors_osc(&a.config.theme.colors);
        let sent = crate::nestbar::outer_colors_in(&sent).unwrap();
        assert_eq!(sent["border_active"], "#090807");
        a.dirty = false;
        // A plain terminal attaches: its own colours come back.
        a.set_outer_colors(None);
        assert_eq!(a.config.theme.colors.border_active, mine);
        assert!(a.dirty);
    }

    /// `theme_colors = "inner"` draws with the colours the ranma in the
    /// focused pane reports, its own theme's again once focus leaves that
    /// pane; and the report passes the innermost's colours on, at its top
    /// level only.
    #[test]
    fn the_focused_inners_colours_are_taken_when_asked_for() {
        use crate::theme::Color;
        let (mut a, id) = with_ranma_inside("ranma.set { theme_colors = 'inner' }");
        let mine = a.config.theme.colors.clone();
        let report = |colors: Option<serde_json::Map<String, serde_json::Value>>| {
            let mut r = crate::nestbar::Report::parse(&format!(
                r#"{{"v":{},"ws":[{{"n":1}}]}}"#,
                crate::nestbar::PROTOCOL
            ))
            .unwrap();
            r.colors = colors;
            r
        };
        let mut theirs = mine.clone();
        theirs.border_active = Color::Rgb(9, 8, 7);
        theirs.bar_bg = Color::Rgb(1, 2, 3);
        let wire = serde_json::to_value(&theirs).unwrap().as_object().cloned();

        // An inner too old to send colours leaves this theme's.
        a.reports.insert(id, report(None));
        a.follow_inner_colors();
        assert_eq!(a.config.theme.colors.border_active, mine.border_active);
        let sent = a.own_report().colors.expect("its own theme's");
        assert_eq!(
            sent["border_active"],
            serde_json::to_value(mine.border_active).unwrap()
        );

        a.reports.insert(id, report(wire.clone()));
        a.dirty = false;
        a.follow_inner_colors();
        assert_eq!(a.config.theme.colors.border_active, Color::Rgb(9, 8, 7));
        assert_eq!(a.config.theme.colors.bar_bg, Color::Rgb(1, 2, 3));
        assert!(a.dirty);
        // Passed on outward as the innermost's, and only at the top.
        let out = a.own_report();
        assert_eq!(out.colors.unwrap()["border_active"], "#090807");
        let nest = out.ws.iter().find_map(|w| w.nest.as_ref()).unwrap();
        assert!(nest.colors.is_none());

        // Focus leaves the pane: this theme's own come back.
        let ws = a.current;
        a.workspaces.get_mut(&ws).unwrap().focused = Some(id + 100);
        a.follow_inner_colors();
        assert_eq!(a.config.theme.colors.border_active, mine.border_active);
        assert_eq!(a.config.theme.colors.bar_bg, mine.bar_bg);
        a.workspaces.get_mut(&ws).unwrap().focused = Some(id);
        a.follow_inner_colors();
        assert_eq!(a.config.theme.colors.border_active, Color::Rgb(9, 8, 7));

        // `"outer"` and `"own"` never take them.
        for setting in ["outer", "own"] {
            let (mut b, id) =
                with_ranma_inside(&format!("ranma.set {{ theme_colors = '{setting}' }}"));
            b.reports.insert(id, report(wire.clone()));
            b.follow_inner_colors();
            assert_eq!(b.config.theme.colors.border_active, mine.border_active);
        }
    }

    /// The outer takes a report only while the pane's title carries the
    /// mark, so the title goes with every report: one the outer lost comes
    /// back with the next report, not only when the title next changes.
    #[test]
    fn every_report_carries_the_title_again() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.set_outer(Some(crate::nestbar::PROTOCOL));
        a.announce();
        a.report_outward();
        let osc = |a: &App| String::from_utf8_lossy(&a.host_out.concat()).into_owned();
        let first = osc(&a);
        let mark = format!("\x1b]2;{}", crate::pane::NESTED_MARKER);
        assert!(first.contains(&mark), "{first:?}");
        assert!(first.contains(";report;"), "{first:?}");
        // The title unchanged, a new report: the title again before it.
        a.host_out.clear();
        a.status = Some("changed".into());
        a.report_outward();
        let next = osc(&a);
        let (t, r) = (next.find(&mark), next.find(";report;"));
        assert!(t.is_some() && t < r, "the title, then the report: {next:?}");
        // Nothing new to report: nothing sent at all.
        a.host_out.clear();
        a.report_outward();
        assert!(a.host_out.is_empty());
    }

    /// Inside another ranma, `paste_image` is the outer one's to do: the
    /// clipboard is on the machine at the keyboard. This one only asks.
    #[test]
    fn a_nested_ranma_asks_the_outer_one_to_paste_the_image() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.set_outer(Some(crate::nestbar::PROTOCOL));
        a.host_out.clear();
        a.run_action(Action::PasteImage);
        assert!(a.pending_pastes.is_empty(), "nothing read here");
        assert_eq!(
            a.host_out,
            vec![crate::nestbar::PASTE_IMAGE.as_bytes().to_vec()]
        );
    }

    /// The request is heard only from a pane a key was just passed to:
    /// printed out of the blue, it would send the clipboard's image there.
    #[test]
    fn a_paste_image_request_nobody_typed_for_is_ignored() {
        let mut a = app(Some(
            r#"ranma.set { paste = { image_command = "exit 1" } }"#,
        ));
        with_pane(&mut a, 1);
        a.paste_image_asked(1);
        assert!(a.pending_pastes.is_empty());
        a.passed_key = Some((1, Instant::now() - Duration::from_secs(5)));
        a.paste_image_asked(1);
        assert!(a.pending_pastes.is_empty(), "too long after the key");
        a.passed_key = Some((2, Instant::now()));
        a.paste_image_asked(1);
        assert!(a.pending_pastes.is_empty(), "a key to another pane");
    }

    /// Inside another ranma, `ranma.open_here` asks the outer one, which is
    /// on the machine with the screen; an outer too old to take it is told
    /// about rather than sent a request it would drop.
    #[test]
    fn a_nested_ranma_asks_the_outer_one_to_open_a_file() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.set_outer(Some(crate::nestbar::PROTOCOL));
        a.host_out.clear();
        a.open_here("/tmp/shot.png".into());
        assert!(a.pending_open.is_none(), "nothing fetched here");
        assert_eq!(
            a.host_out,
            vec![crate::nestbar::open_here_osc("/tmp/shot.png")]
        );
        a.host_out.clear();
        a.set_outer(Some(crate::nestbar::OPEN_HERE_SINCE - 1));
        a.host_out.clear();
        a.open_here("/tmp/shot.png".into());
        assert!(a.host_out.is_empty());
        assert!(!a.toasts.is_empty(), "says the outer is too old");
    }

    /// Attached over ssh with no ranma around the terminal, there is no
    /// screen on this side to open anything on.
    #[test]
    fn open_here_from_a_terminal_across_ssh_says_why_not() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.client_remote = true;
        a.open_here("/tmp/shot.png".into());
        assert!(a.pending_open.is_none());
        assert!(!a.toasts.is_empty());
    }

    /// The request is heard only from a pane that runs a ranma and was
    /// clicked or typed into a moment ago: printed out of the blue, it would
    /// have files opened on this desktop.
    #[test]
    fn an_open_here_request_nobody_clicked_for_is_ignored() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.passed_key = Some((1, Instant::now()));
        a.open_here_asked(1, "/tmp/shot.png".into());
        assert!(a.pending_open.is_none(), "no ranma in the pane");
        let (mut a, id) = with_ranma_inside("");
        a.open_here_asked(id, "/tmp/shot.png".into());
        assert!(a.pending_open.is_none(), "no click");
        a.passed_key = Some((id, Instant::now() - Duration::from_secs(60)));
        a.open_here_asked(id, "/tmp/shot.png".into());
        assert!(a.pending_open.is_none(), "too long after the click");
        a.passed_key = Some((id + 1, Instant::now()));
        a.open_here_asked(id, "/tmp/shot.png".into());
        assert!(a.pending_open.is_none(), "a click in another pane");
        a.passed_key = Some((id, Instant::now()));
        a.open_here_asked(id, "/nowhere/shot.png".into());
        let p = a.pending_open.as_ref().expect("fetching");
        assert!(!p.forward, "the outermost opens it itself");
    }

    /// A click passed to a ranma in a pane is what lets its request in.
    /// The examples' title pieces run, on a real pane, without an error:
    /// `examples_load` only loads them, and a piece that fails does so
    /// only when it is drawn (the showcase's `p.cwd:match`, 2026-11-05).
    #[test]
    fn the_examples_title_pieces_run_on_a_real_pane() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("doc/examples");
        for entry in std::fs::read_dir(&root).unwrap() {
            let dir = entry.unwrap().path();
            if !dir.is_dir() {
                continue;
            }
            let config = crate::config::load(Some(&dir)).unwrap();
            if config.titlebar.is_none() {
                continue;
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let mut a = App::new(config, tx, 100, 20);
            a.layouts_dir = None;
            a.config_dir = None;
            a.run_action("exec sleep 5".parse().unwrap());
            let id = a.focused().unwrap();
            pump(&mut a, &rx, |a| a.panes.contains_key(&id));
            a.run_title_pieces(None);
            let failed: Vec<_> = a
                .piece_values
                .iter()
                .filter(|(_, seg)| seg.iter().any(|p| p.text.ends_with(": error")))
                .map(|((n, _), _)| n.clone())
                .collect();
            assert!(failed.is_empty(), "{}: {failed:?}", dir.display());
            assert!(
                a.piece_values.keys().any(|(_, p)| *p == id),
                "{}: the pieces ran on the pane",
                dir.display()
            );
        }
    }

    #[test]
    fn a_click_into_an_inner_ranma_lets_its_open_here_in() {
        use crossterm::event::{KeyModifiers as K, MouseButton as B, MouseEventKind as E};
        let (tx, rx) = std::sync::mpsc::channel();
        let config = crate::config::load_from(None, None, None).unwrap();
        let mut a = App::new(config, tx, 100, 10);
        // A ranma inside turns the mouse on, so clicks are passed to it.
        let set = format!(
            "exec printf '\\033[?1000h\\033[?1006h\\033]2;{}inner\\007'; sleep 5",
            crate::pane::NESTED_MARKER
        );
        a.run_action(set.parse().unwrap());
        let id = a.focused().unwrap();
        pump(&mut a, &rx, |a| {
            a.panes[&id].hosts_ranma() && a.panes[&id].modes().wants_mouse()
        });
        assert!(a.passed_key.is_none());
        let v = a.frame().views.into_iter().find(|v| v.id == id).unwrap();
        a.handle_mouse(MouseEvent {
            kind: E::Down(B::Left),
            column: v.inner.x + 1,
            row: v.inner.y + 1,
            modifiers: K::CONTROL,
        });
        assert_eq!(a.passed_key.map(|(p, _)| p), Some(id));
    }

    /// A failed fetch says why; an answer for a fetch since replaced is
    /// dropped.
    #[test]
    fn a_fetch_that_failed_says_why() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.pending_open = Some(open_here::PendingOpen {
            id: 3,
            want: crate::fetch::Want::Open,
            forward: false,
            from: None,
            cancel: Default::default(),
            meter: Default::default(),
            toast: None,
        });
        a.handle(AppEvent::Fetched {
            id: 2,
            result: Err("late".into()),
        });
        assert!(a.toasts.is_empty(), "not this fetch's answer");
        assert!(a.pending_open.is_some());
        a.handle(AppEvent::Fetched {
            id: 3,
            result: Err("no such file".into()),
        });
        assert!(a.pending_open.is_none());
        assert_eq!(a.toasts.len(), 1);
    }

    fn fetched(path: &str, ask: Option<&str>) -> crate::fetch::Fetched {
        crate::fetch::Fetched {
            path: path.into(),
            ask: ask.map(str::to_string),
        }
    }

    /// A fetched file that is not of a kind opened unasked is asked about,
    /// naming it, where it came from and why; anything but a `y` leaves it
    /// unopened. A middle ranma passes such a file on, asking nothing.
    #[test]
    fn a_file_not_opened_unasked_is_asked_about() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.pending_open = Some(open_here::PendingOpen {
            id: 1,
            want: crate::fetch::Want::Open,
            forward: false,
            from: Some("vps".into()),
            cancel: Default::default(),
            meter: Default::default(),
            toast: None,
        });
        a.handle(AppEvent::Fetched {
            id: 1,
            result: Ok(fetched(
                "/tmp/ranma-open-1/h/usage.html",
                Some("`html` is not in open_here_kinds"),
            )),
        });
        let p = a.picker().expect("asked");
        assert_eq!(
            p.kind,
            crate::picker::Kind::ConfirmOpen("/tmp/ranma-open-1/h/usage.html".into())
        );
        let msg = p.message.clone().unwrap();
        assert!(
            msg.starts_with("Open usage.html from vps? `html` is not in open_here_kinds."),
            "{msg}"
        );
        assert!(a.toasts.is_empty(), "a question, not a failure");
        a.picker.as_mut().unwrap().opened -= crate::picker::CONFIRM_OPEN_ARMS_AFTER;
        a.picker_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(a.picker().is_none(), "Enter does not open it");

        let (mut a, id) = with_ranma_inside("");
        a.set_outer(Some(crate::nestbar::PROTOCOL));
        a.passed_key = Some((id, Instant::now()));
        a.open_here_asked(id, "/nowhere/usage.html".into());
        let pid = a.pending_open.as_ref().expect("fetching").id;
        a.host_out.clear();
        a.handle(AppEvent::Fetched {
            id: pid,
            result: Ok(fetched("/tmp/ranma-open-1/h/usage.html", None)),
        });
        assert!(a.picker().is_none(), "the middle one does not ask");
        assert_eq!(
            a.host_out,
            vec![crate::nestbar::open_here_osc(
                "/tmp/ranma-open-1/h/usage.html"
            )]
        );
    }

    /// Inside another ranma, `ranma.download_here` asks the outer one, and
    /// an outer from before downloads is told about instead.
    #[test]
    fn a_nested_ranma_asks_the_outer_one_to_download_a_file() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.set_outer(Some(crate::nestbar::PROTOCOL));
        a.host_out.clear();
        a.download_here("/srv/app/log.txt".into());
        assert!(a.pending_open.is_none(), "nothing fetched here");
        assert_eq!(
            a.host_out,
            vec![crate::nestbar::download_here_osc("/srv/app/log.txt")]
        );
        a.set_outer(Some(crate::nestbar::DOWNLOAD_HERE_SINCE - 1));
        a.host_out.clear();
        a.download_here("/srv/app/log.txt".into());
        assert!(a.host_out.is_empty());
        assert!(
            a.toasts.says("too old to download"),
            "says the outer is too old"
        );
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.client_remote = true;
        a.download_here("/srv/app/log.txt".into());
        assert!(a.pending_open.is_none());
        assert!(!a.toasts.is_empty(), "no screen across a bare ssh");
    }

    /// A download request is heard on the same terms as an open: from a
    /// ranma in a pane just clicked into. The outermost keeps the file; a
    /// middle one fetches and passes it on up as a download.
    #[test]
    fn a_download_request_is_heard_like_an_open() {
        let (mut a, id) = with_ranma_inside("");
        a.download_here_asked(id, "/srv/app/log.txt".into());
        assert!(a.pending_open.is_none(), "no click");
        a.passed_key = Some((id, Instant::now()));
        a.download_here_asked(id, "/nowhere/log.txt".into());
        let p = a.pending_open.as_ref().expect("fetching");
        assert_eq!(p.want, crate::fetch::Want::Download);
        assert!(!p.forward, "the outermost keeps it itself");
        let pid = p.id;
        a.handle(AppEvent::Fetched {
            id: pid,
            result: Ok(fetched("/home/u/Downloads/log.txt", None)),
        });
        assert!(a.toasts.says("downloaded to"), "says where it went");

        let (mut a, id) = with_ranma_inside("");
        a.set_outer(Some(crate::nestbar::PROTOCOL));
        a.passed_key = Some((id, Instant::now()));
        a.download_here_asked(id, "/nowhere/log.txt".into());
        let p = a.pending_open.as_ref().expect("fetching");
        assert!(p.forward, "a middle ranma passes it on");
        let pid = p.id;
        a.host_out.clear();
        a.handle(AppEvent::Fetched {
            id: pid,
            result: Ok(fetched("/tmp/ranma-open-1/h/log.txt", None)),
        });
        assert_eq!(
            a.host_out,
            vec![crate::nestbar::download_here_osc(
                "/tmp/ranma-open-1/h/log.txt"
            )]
        );
    }

    /// `ranma.open_here` takes an absolute path, as the far side's ranma
    /// must name the file without a shell to expand it.
    #[test]
    fn open_here_refuses_a_relative_path() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut a = app(Some(
            r#"ranma.bind("alt+z", function() ranma.open_here("shot.png") end, { global = true })
               ranma.bind("alt+x", function() ranma.download_here("log.txt") end, { global = true })"#,
        ));
        with_pane(&mut a, 1);
        a.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT));
        assert!(a.pending_open.is_none());
        assert!(
            a.status
                .as_deref()
                .is_some_and(|s| s.contains("absolute path")),
            "{:?}",
            a.status
        );
        a.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
        assert!(a.pending_open.is_none());
        assert!(
            a.status
                .as_deref()
                .is_some_and(|s| s.contains("download_here: takes an absolute path")),
            "{:?}",
            a.status
        );
    }

    /// Pasted paths into a pane that runs no ssh are only text.
    #[test]
    fn an_image_path_into_a_local_pane_is_typed() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.handle(AppEvent::Input(Event::Paste("/tmp/a.png".into())));
        assert!(a.pending_pastes.is_empty());
    }

    /// A leader button does what the leader does, and a second tap undoes it:
    /// Termux has its own Ctrl key, but nothing that types ranma's leader.
    #[test]
    fn a_leader_button_enters_wm_mode_and_leaves_it() {
        let mut a = app(Some(
            r#"ranma.toolbar("t", { show = true, buttons = { { "◆", "leader", text = "leader" } } })"#,
        ));
        with_pane(&mut a, 1);
        let leader = crate::toolbar::Slot::Button(0);
        assert_eq!(a.button_state("t", leader), ButtonState::Normal);
        a.run_button("t", 0);
        assert_eq!(a.mode, Mode::Wm);
        assert_eq!(a.button_state("t", leader), ButtonState::Active);
        assert_eq!(a.wm_chord(), a.config.settings.leader);
        a.run_button("t", 0);
        assert_eq!(a.mode, Mode::Normal);
        // Scripts reach it too: `ranma action leader`.
        assert_eq!("leader".parse::<Action>().unwrap(), Action::Leader);
    }

    /// Termux opens its keyboard for a tap only while nothing tracks the
    /// mouse: the keyboard button lets go of it for a moment, until a key or
    /// the time is up, and a terminal taking the screen has it back at once.
    #[test]
    fn a_keyboard_button_lets_go_of_the_mouse_for_a_moment() {
        let mut a = app(Some(
            r#"ranma.toolbar("t", { show = true, buttons = { { "⌨", "keyboard", text = "keys" } } })"#,
        ));
        with_pane(&mut a, 1);
        assert!(a.wants_mouse());
        a.run_button("t", 0);
        assert!(!a.wants_mouse());
        let due = a.keyboard_due.unwrap();
        assert!(
            a.next_deadline().is_some_and(|d| d <= due),
            "the loop wakes for it"
        );
        a.run_timers(due - Duration::from_millis(1));
        assert!(!a.wants_mouse());
        a.run_timers(due);
        assert!(a.wants_mouse());

        a.run_button("t", 0);
        key(&mut a, crossterm::event::KeyCode::Char('x'));
        assert!(a.wants_mouse(), "typing: the keyboard is open");

        a.run_button("t", 0);
        a.driven_by(false, false);
        assert!(a.wants_mouse());
        assert_eq!("keyboard".parse::<Action>().unwrap(), Action::Keyboard);
    }

    /// A sheet open on the phone closes when the desk takes the screen (its
    /// profile changes); a second phone driving keeps it.
    #[test]
    fn a_sheet_goes_with_the_profile_it_was_drawn_for() {
        let mut a = phone(34);
        a.run_action(Action::WorkspaceSwitcher);
        a.driven_by(true, true);
        assert!(a.picker.is_some(), "the same profile");
        a.driven_by(false, false);
        assert!(a.picker.is_none());
    }

    #[test]
    fn a_session_accent_colours_its_border_workspace_and_name() {
        use crate::theme::Color;
        let mut a = app(Some("ranma.session('main', { accent = '#ff0000' })"));
        let base = a.config.theme.colors.clone();
        assert_eq!(a.colors().border_active, Color::Rgb(0xff, 0, 0));
        assert_eq!(a.colors().ws_active_bg, Color::Rgb(0xff, 0, 0));
        assert_eq!(a.colors().mode_bg, base.mode_bg, "WM mode keeps its colour");
        // Set at run time, it wins over the config; `none` gives the config back.
        a.run_action("session_accent 4".parse().unwrap());
        assert_eq!(a.colors().bar_accent, Color::Indexed(4));
        a.run_action("session_accent none".parse().unwrap());
        assert_eq!(a.colors().bar_accent, Color::Rgb(0xff, 0, 0));
        // A session with no accent anywhere draws with the theme.
        assert_eq!(app(None).colors().border_active, base.border_active);
    }

    #[test]
    fn a_module_asks_for_the_themes_own_roles_by_name() {
        let lua = mlua::Lua::new();
        let mut roles = std::collections::BTreeMap::new();
        let git = crate::theme::RoleDef {
            fg: Some(crate::theme::Color::Rgb(1, 2, 3)),
            bg: None,
            styles: crate::theme::Attrs::bold(),
            left: None,
            right: None,
            padding_left: 0,
            padding_right: 0,
            separator: None,
        };
        roles.insert("git".to_string(), git);
        let seg = |code: &str| {
            let v: Value = lua.load(code).eval().unwrap();
            lua_segment(&v, None, &roles, "test")
        };
        let s = seg(r#"return { text = "main", style = "git" }"#);
        assert_eq!((s[0].text.as_str(), s[0].style), ("main", Style::Role(git)));
        assert_eq!(
            seg(r#"return { text = "x", style = "dim" }"#)[0].style,
            Style::Dim
        );
        // A name the theme does not have is drawn as normal (the journal
        // says so), as a configured style the theme lacks is.
        let s = seg(r#"return { text = "x", style = "gti" }"#);
        assert_eq!((s[0].text.as_str(), s[0].style), ("x", Style::Normal));
    }

    #[test]
    fn pickers_fit_any_screen_however_small() {
        // A nested ranma in a narrow pane asked to quit panicked here: the
        // question's minimum width was larger than the screen.
        for w in 0..40u16 {
            for h in 0..8u16 {
                let mut a = app(None);
                a.screen = Rect::new(0, 0, w, h);
                a.confirm_quit();
                let l = a.picker_layout().unwrap();
                assert!(l.outer.w <= w && l.outer.h <= h, "{w}x{h}: {:?}", l.outer);
                a.picker = None;
                a.open_palette(crate::picker::PaletteMode::Help);
                let l = a.picker_layout().unwrap();
                assert!(l.outer.w <= w && l.outer.h <= h, "{w}x{h}: {:?}", l.outer);
            }
        }
    }

    #[test]
    fn typing_goes_to_every_marked_pane_only_from_a_marked_one() {
        let mut a = app(None);
        for id in [1, 2, 3] {
            with_pane(&mut a, id);
        }
        a.workspaces.get_mut(&1).unwrap().focused = Some(1);
        assert_eq!(a.typing_targets(), vec![1]);
        a.run_action(Action::SyncToggle);
        a.workspaces.get_mut(&1).unwrap().focused = Some(3);
        a.run_action(Action::SyncToggle);
        // Focused on a marked pane: both marked ones, not the unmarked 2.
        let mut t = a.typing_targets();
        t.sort();
        assert_eq!(t, vec![1, 3]);
        assert_eq!(a.synced_here(), 2);
        // Focused on the unmarked one: only it.
        a.workspaces.get_mut(&1).unwrap().focused = Some(2);
        assert_eq!(a.typing_targets(), vec![2]);
        a.run_action(Action::SyncClear);
        assert_eq!(a.synced_here(), 0);
    }

    #[test]
    fn the_pane_menu_opens_at_the_pointer_on_that_pane() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        with_pane(&mut a, 2);
        a.workspaces.get_mut(&1).unwrap().focused = Some(1);
        a.open_pane_menu(2, 70, 20);
        assert_eq!(a.focused(), Some(2), "the menu is about the pane clicked");
        let p = a.picker.as_ref().unwrap();
        let labels: Vec<String> = p.visible().into_iter().map(|i| i.label).collect();
        assert_eq!(labels.first().map(String::as_str), Some("Float"));
        assert!(labels.iter().any(|l| l == "Close"));
        // Kept on the 80x24 screen however near the corner it was opened.
        let l = a.picker_layout().unwrap();
        assert!(
            l.outer.right() <= 80 && l.outer.bottom() <= 24,
            "{:?}",
            l.outer
        );
        assert!(l.outer.x <= 70 && l.outer.y <= 20);
        // Every entry is an action that parses.
        for it in p.visible() {
            match it.target {
                crate::picker::Target::Run(line) => {
                    assert!(line.parse::<Action>().is_ok(), "{line}")
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn the_pointer_over_a_menu_row_selects_it() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.open_pane_menu(1, 10, 5);
        let l = a.picker_layout().unwrap();
        let at = |kind, row| {
            AppEvent::Input(Event::Mouse(MouseEvent {
                kind,
                column: l.list.x + 1,
                row,
                modifiers: crossterm::event::KeyModifiers::NONE,
            }))
        };
        assert_eq!(a.picker.as_ref().unwrap().selected, 0);
        a.handle(at(MouseEventKind::Moved, l.list.y + 2));
        assert_eq!(a.picker.as_ref().unwrap().selected, 2, "hovered");
        // Past the last row, or outside the list, nothing changes.
        a.handle(at(MouseEventKind::Moved, l.outer.bottom() + 1));
        assert_eq!(a.picker.as_ref().unwrap().selected, 2);
        // The keys still move from where the pointer left it.
        let down = KeyEvent::new(
            crossterm::event::KeyCode::Down,
            crossterm::event::KeyModifiers::NONE,
        );
        a.handle(AppEvent::Input(Event::Key(down)));
        assert_eq!(a.picker.as_ref().unwrap().selected, 3);
        assert!(a.picker.is_some(), "hovering never picks");
    }

    #[test]
    fn a_right_click_on_a_workspace_opens_its_menu() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.workspaces.entry(3).or_default().name = Some("web".into());
        let bar = a.bar_rect().unwrap();
        let (px, _) = a
            .bar_pieces(bar.w)
            .into_iter()
            .find(|(_, p)| p.click == Some(Click::Workspace(3)))
            .expect("workspace 3 has a chip");
        let right = |kind| {
            AppEvent::Input(Event::Mouse(MouseEvent {
                kind,
                column: bar.x + px,
                row: bar.y,
                modifiers: crossterm::event::KeyModifiers::NONE,
            }))
        };
        a.handle(right(MouseEventKind::Down(MouseButton::Right)));
        a.handle(right(MouseEventKind::Up(MouseButton::Right)));
        assert_eq!(a.current, 3, "the menu is about the workspace clicked");
        let p = a.picker.as_ref().expect("a menu");
        assert_eq!(p.title, "workspace 3:web");
        let labels: Vec<String> = p.visible().into_iter().map(|i| i.label).collect();
        assert!(labels.iter().any(|l| l == "Rename"), "{labels:?}");
        assert!(!labels.iter().any(|l| l == "Float"), "not the pane menu");
        // Empty, it has nothing to equalize and nothing to send away.
        assert!(
            !labels
                .iter()
                .any(|l| l == "Equalize" || l.starts_with("Send"))
        );
        for it in p.visible() {
            match it.target {
                crate::picker::Target::Run(line) => {
                    assert!(line.parse::<Action>().is_ok(), "{line}")
                }
                other => panic!("{other:?}"),
            }
        }
        // An occupied workspace can be equalized and sent away.
        a.picker = None;
        a.open_workspace_menu(1, 0, 0);
        let labels: Vec<String> = a
            .picker
            .as_ref()
            .unwrap()
            .visible()
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert!(labels.iter().any(|l| l == "Equalize"), "{labels:?}");
        assert!(labels.iter().any(|l| l.starts_with("Send")), "{labels:?}");
    }

    #[test]
    fn a_bar_message_goes_after_five_seconds() {
        let mut a = app(None);
        let t = Instant::now();
        a.status = Some("paste_image: no clipboard here".into());
        a.run_timers(t);
        // Other timers (the bar's clock) may be due sooner; the loop wakes by then.
        assert!(
            a.next_deadline().is_some_and(|d| d <= t + STATUS_FOR),
            "the loop wakes for it"
        );
        a.run_timers(t + STATUS_FOR - Duration::from_millis(1));
        assert!(a.status.is_some());
        a.run_timers(t + STATUS_FOR);
        assert_eq!(a.status, None);
        assert_eq!(a.status_seen, None);
        // A different message starts its own five seconds.
        a.status = Some("one".into());
        a.run_timers(t);
        a.status = Some("two".into());
        a.run_timers(t + Duration::from_secs(4));
        a.run_timers(t + STATUS_FOR);
        assert_eq!(a.status.as_deref(), Some("two"));
        a.run_timers(t + Duration::from_secs(9));
        assert_eq!(a.status, None);
    }

    #[test]
    fn the_which_key_hint_waits_for_a_pause_and_steps_aside() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut a = app(None);
        let leader = a.config.settings.leader;
        a.enter_wm(leader);
        let due = a.hint_due.expect("due after the pause");
        a.run_timers(due - Duration::from_millis(1));
        assert!(!a.which_key_shown(), "not before the pause");
        a.run_timers(due);
        assert!(a.which_key_shown());
        // A key puts it away; the next pause is twice the first.
        let t = Instant::now();
        a.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
        assert!(!a.which_key_shown());
        assert!(a.hint_due.unwrap() >= t + Duration::from_millis(999));
        // Something else up (a picker) keeps it away even when due.
        a.run_timers(a.hint_due.unwrap());
        a.open_palette(crate::picker::PaletteMode::Help);
        assert!(!a.which_key_shown());
        // Off in the config: never due.
        let mut off = app(Some("ranma.set { wm_mode = { hint = false } }"));
        off.enter_wm(leader);
        assert!(off.hint_due.is_none());
    }

    #[test]
    fn a_user_mode_lets_global_binds_through_and_wm_mode_does_not() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut a = app(Some(
            r#"ranma.mode("vi", { binds = { h = "send left" } })
               ranma.bind("alt+z", function() ranma.notify("global") end, { global = true })"#,
        ));
        let alt_z = KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT);
        a.enter_user_mode("vi");
        a.handle_key(alt_z);
        assert_eq!(a.status.as_deref(), Some("global"));
        assert_eq!(a.mode, Mode::Wm, "the mode stays");
        assert!(a.user_mode_label().is_some());
        // Plain WM mode keeps swallowing it.
        a.status = None;
        a.enter_wm(a.config.settings.leader);
        a.handle_key(alt_z);
        assert_eq!(a.status.as_deref(), Some("alt+z is not bound"));
    }

    #[test]
    fn the_hint_stands_where_hint_at_says_and_a_mode_may_say_otherwise() {
        let mut a = app(Some(
            r#"ranma.set { wm_mode = { hint_at = "top_right" } }
               ranma.mode("low", { hint_at = "bottom_left", binds = { h = "send left" } })
               ranma.mode("same", { binds = { h = "send left" } })"#,
        ));
        let w = a.screen.w as usize;
        // (row, column) of the panel's top-left corner, and of its bottom edge.
        let corner = |a: &App| {
            let rows = screen(a);
            let top = rows.iter().position(|r| r.contains('╭')).expect("a panel");
            let bot = rows.iter().position(|r| r.contains('╰')).unwrap();
            let col = rows[top].chars().position(|c| c == '╭').unwrap();
            (top, col, rows[top].chars().count(), bot, rows.len())
        };
        a.enter_wm(a.config.settings.leader);
        a.run_timers(a.hint_due.unwrap());
        let (top, col, end, _, _) = corner(&a);
        assert_eq!(top, 0, "top: the bar is at the bottom");
        assert!(col > 0 && end == w, "right edge: {col}..{end} of {w}");
        a.enter_user_mode("low");
        a.run_timers(a.hint_due.unwrap());
        let (_, col, _, bot, rows) = corner(&a);
        assert_eq!((col, bot), (0, rows - 2), "bottom left, above the bar");
        a.enter_user_mode("same");
        a.run_timers(a.hint_due.unwrap());
        assert_eq!(corner(&a).0, 0, "no hint_at of its own: the setting's");
        assert!(
            crate::config::load_from(None, None, Some(r#"ranma.mode("m", { hint_at = "up" })"#))
                .err()
                .is_some_and(|e| e.to_string().contains("hint_at must be one of"))
        );
        assert!(
            crate::config::load_from(
                None,
                None,
                Some(r#"ranma.set { wm_mode = { hint_at = "up" } }"#)
            )
            .is_err()
        );
    }

    #[test]
    fn a_user_modes_hint_is_titled_and_grouped_by_the_mode() {
        let mut a = app(Some(
            r#"ranma.mode("vi", { label = "NORMAL", binds = {
                 h = "send left", i = { function() end, desc = "insert" } } })"#,
        ));
        a.enter_user_mode("vi");
        a.run_timers(a.hint_due.expect("due"));
        assert!(a.which_key_shown());
        // The hint's top border carries its title.
        let title = |a: &App| screen(a).into_iter().find(|r| r.contains('╭')).unwrap();
        assert!(title(&a).starts_with("╭ NORMAL "), "titled by the mode");
        let s = screen(&a).join("\n");
        assert!(s.contains("│ normal "), "its keys under its name:\n{s}");
        assert!(!s.contains("yours"), "{s}");
        // Plain WM mode keeps the leader for a title.
        a.enter_wm(a.config.settings.leader);
        a.run_timers(a.hint_due.expect("due"));
        assert!(title(&a).starts_with("╭ ctrl+b "), "{}", title(&a));
    }

    #[test]
    fn the_outer_leader_in_a_user_mode_opens_wm_mode() {
        use crossterm::event::{KeyCode as C, KeyModifiers as K};
        let mut a = app(Some(
            r#"ranma.set { outer_leader = "ctrl+alt+b" }
               ranma.mode("vi", { label = "NORMAL", binds = { h = "send left" } })"#,
        ));
        with_pane(&mut a, 1);
        a.enter_user_mode("vi");
        a.handle_key(KeyEvent::new(C::Char('b'), K::CONTROL | K::ALT));
        assert_eq!(a.mode, Mode::Wm, "still WM mode, not dropped to normal");
        assert!(a.user_mode.is_none(), "with WM mode's keys, not the mode's");
        assert_eq!(a.wm_chord(), a.config.settings.outer_leader);
    }

    /// What an outer ranma types to reach a workspace of this one (its bar's
    /// nested workspaces, `reach_nested`): the outer leader, then the key.
    /// In a user mode that once typed the digit into the program instead.
    #[test]
    fn an_outers_typed_workspace_key_switches_from_a_user_mode() {
        use crossterm::event::{KeyCode as C, KeyModifiers as K};
        let mut a = app(Some(
            r#"ranma.set { outer_leader = "ctrl+alt+b" }
               ranma.mode("vi", { label = "NORMAL", binds = { h = "send left" } })"#,
        ));
        with_pane(&mut a, 1);
        a.enter_user_mode("vi");
        a.handle_key(KeyEvent::new(C::Char('b'), K::CONTROL | K::ALT));
        a.handle_key(KeyEvent::new(C::Char('2'), K::NONE));
        assert_eq!(a.current, 2, "the digit switched, it was not typed");
    }

    #[test]
    fn a_user_mode_keeps_the_mouse_of_normal_mode() {
        use crossterm::event::{
            KeyModifiers as K, MouseButton as B, MouseEvent as M, MouseEventKind as E,
        };
        let ev = |kind, x, y| M {
            kind,
            column: x,
            row: y,
            modifiers: K::NONE,
        };
        let mut a = app(Some(
            r#"ranma.set { mouse = "hover" }
               ranma.mode("vi", { label = "NORMAL", binds = { h = "send left" } })"#,
        ));
        for id in [1, 2] {
            with_pane(&mut a, id);
        }
        a.workspaces.get_mut(&1).unwrap().focused = Some(1);
        a.enter_user_mode("vi");
        let f = a.frame();
        let v2 = f.views.iter().find(|v| v.id == 2).unwrap().inner;
        let (x, y) = (v2.x + 1, v2.y + 1);
        // Hovering focuses, as it does outside WM mode.
        a.handle_mouse(ev(E::Moved, x, y));
        assert_eq!(a.focused(), Some(2), "hover focus");
        // A press on a float is the program's (or a selection's), not WM
        // mode's grab-anywhere move.
        a.run_action(Action::ToggleFloating);
        let f = a.frame();
        let v2 = f.views.iter().find(|v| v.id == 2).unwrap();
        assert!(v2.floating);
        let (x, y) = (v2.inner.x + 1, v2.inner.y + 1);
        a.handle_mouse(ev(E::Down(B::Left), x, y));
        assert!(!matches!(a.drag, Some(Drag::Move { .. })), "{:?}", a.drag);
        a.handle_mouse(ev(E::Up(B::Left), x, y));
        assert!(a.user_mode.is_some(), "the mouse does not end the mode");
        // Plain WM mode still grabs it.
        a.enter_wm(a.config.settings.leader);
        a.handle_mouse(ev(E::Down(B::Left), x, y));
        assert!(
            matches!(a.drag, Some(Drag::Move { id: 2, .. })),
            "{:?}",
            a.drag
        );
    }

    #[test]
    fn a_user_mode_has_its_own_hint_and_its_label_reaches_the_outer_bar() {
        let mut a = app(Some(
            r#"ranma.mode("quiet", { label = "NORMAL", hint = false, binds = { h = "send left" } })
               ranma.mode("slow", { hint = 2, binds = { h = "send left" } })
               ranma.mode("same", { hint = true, binds = { h = "send left" } })"#,
        ));
        let t = Instant::now();
        a.enter_user_mode("quiet");
        assert!(a.hint_due.is_none(), "hint = false: never due");
        let r = a.own_report();
        assert_eq!(
            (r.mode.as_str(), r.mode_label.as_deref()),
            ("wm", Some("NORMAL"))
        );
        assert_eq!(r.mode_chip().as_deref(), Some("NORMAL"));
        a.enter_user_mode("slow");
        assert!(a.hint_due.unwrap() >= t + Duration::from_secs(2));
        a.enter_user_mode("same");
        assert!(
            a.hint_due.unwrap() < t + Duration::from_secs(1),
            "follows wm_mode.hint"
        );
        // Plain WM mode reports no label, so the outer says WM as before.
        a.enter_wm(a.config.settings.leader);
        let r = a.own_report();
        assert_eq!(r.mode_label, None);
        assert_eq!(r.mode_chip().as_deref(), Some("WM"));
        assert!(
            crate::config::load_from(None, None, Some(r#"ranma.mode("m", { hint = 11 })"#))
                .err()
                .is_some_and(|e| e.to_string().contains("seconds from 0 to 10"))
        );
    }

    fn names(app: &App) -> Vec<Option<String>> {
        app.workspace_list().into_iter().map(|w| w.5).collect()
    }

    #[test]
    fn a_workspace_is_named_after_its_program_until_given_a_name() {
        let mut a = app(None);
        with_pane(&mut a, 5);
        assert_eq!(names(&a), [None], "nothing read yet");
        a.programs.insert(5, "nvim".into());
        assert_eq!(names(&a), [Some("nvim".into())]);
        a.rename_workspace(1, "web");
        assert_eq!(names(&a), [Some("web".into())]);

        let mut a = app(Some("ranma.module('workspaces', { label = 'number' })"));
        with_pane(&mut a, 5);
        a.programs.insert(5, "nvim".into());
        assert_eq!(names(&a), [None]);
    }

    #[test]
    fn programs_are_read_after_events_at_most_every_interval() {
        let mut a = app(None);
        let t = Instant::now();
        a.note_programs(t, false);
        assert_eq!(a.programs_read, Some(t));
        assert_eq!(a.programs_due, None, "a read now needs no timer");
        // Soon after: not read again, but once the interval is up.
        a.note_programs(t + Duration::from_millis(100), false);
        assert_eq!(a.programs_read, Some(t));
        assert_eq!(a.programs_due, Some(t + PROGRAMS_EVERY));
        a.run_timers(t + PROGRAMS_EVERY);
        assert_eq!(a.programs_read, Some(t + PROGRAMS_EVERY));
        // The timer's read sets no new timer: idle stays idle.
        assert_eq!(a.programs_due, None);
        // A key reads now and once more after the interval, and no more.
        let k = t + PROGRAMS_EVERY * 4;
        a.note_programs(k, true);
        assert_eq!(a.programs_read, Some(k));
        assert_eq!(a.programs_due, Some(k + PROGRAMS_EVERY));
        a.run_timers(k + PROGRAMS_EVERY);
        assert_eq!(a.programs_due, None);
    }

    /// Workspaces labelled by number need no program names, but a border
    /// title that shows one still does (c514: `{index}:{program}[ {cwd} ]`
    /// drew `1:`, its program never read).
    #[test]
    fn numbered_workspaces_still_read_what_a_border_title_shows() {
        let mut a = app(Some("ranma.module('workspaces', { label = 'number' })"));
        let t = Instant::now();
        a.note_programs(t, false);
        assert_eq!(
            a.programs_read, None,
            "nothing shows a program: idle stays idle"
        );
        for fmt in [" {index}:{program} ", " {cwd} ", " {icon} "] {
            let mut a = app(Some("ranma.module('workspaces', { label = 'number' })"));
            a.config.theme.border.title_format = crate::theme::Format::parse(fmt).unwrap();
            a.note_programs(t, false);
            assert_eq!(a.programs_read, Some(t), "{fmt}");
        }
        let mut a = app(Some(
            "ranma.module('workspaces', { label = 'number' }) ranma.titlebar { left = { 'icon' } }",
        ));
        a.note_programs(t, false);
        assert_eq!(a.programs_read, Some(t), "the icon piece");
    }

    fn title(a: &mut App) -> String {
        a.host_title.clear();
        a.host_out.clear();
        a.announce();
        a.host_title.clone()
    }

    #[test]
    fn the_title_names_this_host_when_the_client_came_over_ssh() {
        let host = crate::pane::hostname();
        let mut a = app(None);
        assert_eq!(title(&mut a), crate::pane::NESTED_MARKER);
        a.client_remote = true;
        assert_eq!(title(&mut a), format!("⧉ ranma@{host}"));
        assert!(String::from_utf8_lossy(&a.host_out.concat()).contains(&format!("ranma@{host}")));

        let mut a = app(Some("ranma.set { title_host = 'always' }"));
        assert_eq!(title(&mut a), format!("⧉ ranma@{host}"));
        let mut a = app(Some("ranma.set { title_host = 'never' }"));
        a.client_remote = true;
        assert_eq!(title(&mut a), crate::pane::NESTED_MARKER);
    }

    #[test]
    fn timers_fire_and_a_failing_repeating_one_stops() {
        let mut a = app(Some(
            r#"
            ranma.defer(0, function() ranma.notify("deferred") end)
            local dropped = ranma.defer(0, function() ranma.notify("cancelled ran") end)
            ranma.cancel(dropped)
            "#,
        ));
        a.run_timers(Instant::now() + Duration::from_millis(1));
        assert_eq!(a.status.as_deref(), Some("deferred"));
        assert_eq!(a.config.jobs.next_due(), None, "a deferred timer runs once");

        let mut a = app(Some(r#"ranma.every(50, function() error("broken") end)"#));
        a.run_timers(Instant::now() + Duration::from_millis(60));
        let status = a.status.clone().unwrap();
        assert!(
            status.contains("broken") && status.contains("stopped"),
            "{status}"
        );
        assert_eq!(a.config.jobs.next_due(), None);
    }

    #[test]
    fn a_spawned_process_calls_back_with_its_lines_and_its_end() {
        let config = crate::config::load_from(None, None, None).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.call_lua(|lua| {
            lua.load(
                r#"
                got = {}
                ranma.spawn({ "sh", "-c", "echo one; echo two; exit 4" }, {
                  on_line = function(l) table.insert(got, l) end,
                  on_exit = function(r)
                    ranma.notify(table.concat(got, ",") .. " exit " .. r.code)
                  end,
                })
                "#,
            )
            .exec()
        })
        .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while a.status.as_deref().is_none_or(|s| !s.contains("exit")) && Instant::now() < until {
            if let Ok(ev) = rx.recv_timeout(Duration::from_millis(100)) {
                a.handle(ev);
            }
        }
        assert_eq!(a.status.as_deref(), Some("one,two exit 4"));
    }

    #[test]
    fn a_spawned_job_knows_the_pane_it_was_spawned_from() {
        let config = crate::config::load_from(None, None, None).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        let run = |a: &mut App| {
            a.status = None;
            a.call_lua(|lua| {
                lua.load(
                    r#"ranma.spawn({ "sh", "-c", 'printf "%s" "${RANMA_PANE:-none}"' }, {
                      on_exit = function(r) ranma.notify("pane " .. r.stdout) end })"#,
                )
                .exec()
            })
            .unwrap();
            let until = Instant::now() + Duration::from_secs(5);
            while a.status.is_none() && Instant::now() < until {
                if let Ok(ev) = rx.recv_timeout(Duration::from_millis(100)) {
                    a.handle(ev);
                }
            }
            a.status.clone()
        };
        // None focused: none, not whatever RANMA_PANE the server inherited.
        assert_eq!(run(&mut a).as_deref(), Some("pane none"));
        with_pane(&mut a, 7);
        assert_eq!(run(&mut a).as_deref(), Some("pane 7"));
    }

    fn key(a: &mut App, code: crossterm::event::KeyCode) {
        a.handle(AppEvent::Input(Event::Key(KeyEvent::new(
            code,
            crossterm::event::KeyModifiers::NONE,
        ))));
    }

    fn typed(a: &mut App, text: &str) {
        for c in text.chars() {
            key(a, crossterm::event::KeyCode::Char(c));
        }
    }

    #[test]
    fn a_plugins_picker_calls_back_with_the_item_and_the_query() {
        use crossterm::event::KeyCode;
        let mut a = app(None);
        a.call_lua(|lua| {
            lua.load(
                r#"
                ranma.picker {
                  title = "hits",
                  items = { "alpha", { label = "beta", detail = "line -3", line = -3 }, "gamma" },
                  on_select = function(item, query)
                    ranma.notify(item.label .. " " .. item.line .. " " .. query)
                  end,
                  on_cancel = function() ranma.notify("cancelled") end,
                }
                "#,
            )
            .exec()
        })
        .unwrap();
        let p = a.picker.as_ref().unwrap();
        assert_eq!(
            (p.kind.clone(), p.title.as_str()),
            (crate::picker::Kind::Lua, "hits")
        );
        assert_eq!(p.visible().len(), 3);
        typed(&mut a, "bet");
        key(&mut a, KeyCode::Enter);
        assert!(a.picker.is_none());
        assert_eq!(a.status.as_deref(), Some("beta -3 bet"));

        a.call_lua(|lua| {
            lua.load(r#"ranma.picker { items = { "x" }, on_select = print, on_cancel = function() ranma.notify("cancelled") end }"#)
                .exec()
        })
        .unwrap();
        key(&mut a, KeyCode::Esc);
        assert_eq!(a.status.as_deref(), Some("cancelled"));
    }

    #[test]
    fn a_plugins_prompt_calls_back_with_the_text() {
        use crossterm::event::KeyCode;
        let mut a = app(None);
        a.call_lua(|lua| {
            lua.load(r#"ranma.input { title = "search", text = "err", on_submit = function(t) ranma.notify("got " .. t) end }"#)
                .exec()
        })
        .unwrap();
        assert_eq!(a.picker.as_ref().unwrap().query, "err");
        typed(&mut a, "or");
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.status.as_deref(), Some("got error"));
    }

    fn lua(a: &mut App, src: &str) {
        a.call_lua(|lua| lua.load(src).exec()).unwrap();
    }

    const AGENTS: &str = r#"
        ran = {}
        s = ranma.screen {
          title = "agents", options = true, group = "agents",
          keys = { { "n", "new", function(row) table.insert(ran, "new " .. tostring(row)) end } },
          body = {
            { "heading", "Needs you", count = 1 },
            { "row", id = "api", name = "api · claude", value = { "? 12m", "urgent" },
              keys = { { "a", "answer", function(row) table.insert(ran, "answer " .. row) end } } },
            { "row", id = "vol", name = "Volume", value = { slider = 0.5 },
              on_change = function(d) table.insert(ran, "step " .. d) end },
          },
          on_close = function() table.insert(ran, "closed") end,
        }
    "#;

    fn ran(a: &App) -> Vec<String> {
        a.config.lua.load("return ran").eval().unwrap()
    }

    const KEPT: &str = r#"
        s = ranma.screen {
          title = "hako", id = "hako", keep = true, filter = "names",
          body = {
            { "heading", "Installed", id = "g:i", fold = false, count = 2 },
            { "row", id = "a", name = "a.ranma" },
            { "row", id = "b", name = "b.ranma", keys = { { "u", "update", function() end } } },
          },
        }
    "#;

    /// A screen opened with `keep` stays over a reload, waiting, and the
    /// new Lua takes it back where the user was; one without closes.
    #[test]
    fn a_kept_screen_outlives_the_reload_and_is_taken_back() {
        use crossterm::event::KeyCode;
        let mut a = app(None);
        a.reload_with = Some(Box::new(|p| {
            crate::config::load_from_as(None, None, None, p)
        }));
        lua(&mut a, KEPT);
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Down);
        assert_eq!(a.plugin_screen().unwrap().screen.sel.as_deref(), Some("b"));
        a.reload_config();
        let ps = a.plugin_screen().expect("kept");
        assert!(ps.screen.adopting);
        assert_eq!(ps.screen.status.as_ref().unwrap().0, "reloading");
        assert_eq!(ps.screen.footer.as_deref(), Some(KEYS_WAIT_FOR_TESTS));
        assert!(ps.hooks.row_keys.is_empty(), "the old Lua's functions went");
        let kept: bool = a
            .call_lua(|lua| lua.load(r#"return ranma.screen_kept("hako")"#).eval())
            .unwrap();
        assert!(kept);
        typed(&mut a, "u");
        assert!(a.plugin_screen().is_some(), "keys wait");
        lua(&mut a, &KEPT.replace("a.ranma", "a.ranma ✓"));
        let ps = a.plugin_screen().unwrap();
        assert!(!ps.screen.adopting);
        assert_eq!(ps.screen.sel.as_deref(), Some("b"), "where the user was");
        assert!(
            ps.hooks
                .row_keys
                .contains_key(&("b".to_string(), "u".to_string()))
        );
        let kept: bool = a
            .call_lua(|lua| lua.load(r#"return ranma.screen_kept("hako")"#).eval())
            .unwrap();
        assert!(!kept, "taken back");
        // Not taken back in time: it closes.
        a.reload_config();
        a.screen_timers(Instant::now() + Duration::from_secs(3));
        assert!(a.plugin_screen().is_none());
        // Without keep, a reload closes it at once.
        lua(&mut a, AGENTS);
        a.reload_config();
        assert!(a.plugin_screen().is_none());
    }

    /// Reloads a file change sets off wait while a plugin holds them and
    /// come as one at the release; one asked for goes at once.
    #[test]
    fn config_events_that_reload_and_a_dropped_queue_does_too() {
        use notify::event::{AccessKind, CreateKind, Event, EventKind, Flag, ModifyKind};
        let ev = |kind, path: &str| Event::new(kind).add_path(path.into());
        let changed = EventKind::Modify(ModifyKind::Any);
        assert!(config_event_matters(&ev(changed, "/c/init.lua")));
        assert!(config_event_matters(&ev(changed, "/c/themes/sumi.toml")));
        // A plugin directory linked in: the directory itself, no file of it.
        assert!(config_event_matters(&ev(
            EventKind::Create(CreateKind::Any),
            "/c/plugin"
        )));
        assert!(!config_event_matters(&ev(changed, "/c/notes.txt")));
        assert!(!config_event_matters(&ev(
            EventKind::Access(AccessKind::Any),
            "/c/init.lua"
        )));
        // The kernel dropped events: anything may have changed, so reload.
        let overflow = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert!(config_event_matters(&overflow));
    }

    #[test]
    fn held_reloads_wait_for_the_release_and_come_as_one() {
        let loads = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut a = app(None);
        let n = loads.clone();
        a.reload_with = Some(Box::new(move |p| {
            n.set(n.get() + 1);
            crate::config::load_from_as(None, None, None, p)
        }));
        lua(&mut a, r#"ranma.hold_reload("hako")"#);
        let now = Instant::now();
        for _ in 0..3 {
            a.reload_at = Some(now);
            a.run_timers(now);
        }
        assert_eq!(loads.get(), 0, "held");
        assert!(a.reload_waiting);
        lua(&mut a, r#"ranma.release_reload("hako")"#);
        a.run_timers(now);
        assert_eq!(loads.get(), 1, "one reload for the three");
        assert!(!a.reload_waiting);
        // A hold forgotten for too long is let go.
        a.hold_reload("forgot".into());
        a.reload_at = Some(now);
        a.run_timers(now);
        assert_eq!(loads.get(), 1);
        a.run_timers(now + RELOAD_HOLD_MAX + Duration::from_secs(1));
        assert_eq!(loads.get(), 2);
        // A reload asked for does not wait, and clears the holds.
        a.hold_reload("hako".into());
        a.reload_config();
        assert_eq!(loads.get(), 3);
        assert!(a.reload_holds.is_empty());
    }

    #[test]
    fn a_plugin_screen_opens_takes_keys_and_calls_back() {
        use crossterm::event::KeyCode;
        let mut a = app(None);
        lua(&mut a, AGENTS);
        assert_eq!(a.plugin_screen().unwrap().screen.title, "agents");
        assert_eq!(a.segment("mode"), vec![Piece::new(" AGENTS ", Style::Mode)]);
        typed(&mut a, "a");
        typed(&mut a, "n");
        key(&mut a, KeyCode::Down);
        key(&mut a, KeyCode::Right);
        key(&mut a, KeyCode::Left);
        assert_eq!(ran(&a), ["answer api", "new api", "step 1", "step -1"]);
        // Live content: the selection stays on its row.
        lua(
            &mut a,
            r#"s:set { status = { "1 needs you", "urgent" }, body = {
            { "row", id = "new", name = "new one" }, { "row", id = "vol", name = "Volume", value = { slider = 0.6 } } } }"#,
        );
        let ps = a.plugin_screen().unwrap();
        assert_eq!(ps.screen.selected().unwrap().id, "vol");
        assert_eq!(ps.screen.status.as_ref().unwrap().0, "1 needs you");
        key(&mut a, KeyCode::Esc);
        assert!(a.plugin_screen().is_none());
        assert_eq!(ran(&a).last().unwrap(), "closed");
        // Closed by the plugin: no on_close.
        lua(&mut a, AGENTS);
        lua(&mut a, "s:close()");
        assert!(a.plugin_screen().is_none());
        assert!(ran(&a).is_empty());
    }

    #[test]
    fn a_plugins_module_with_on_click_is_clicked() {
        let config = crate::config::load_from(
            None,
            None,
            Some(
                r#"clicked = 0
                ranma.module("hako", { render = function() return "hako ↑3" end,
                                       on_click = function() clicked = clicked + 1 end })
                ranma.module("plain", { render = function() return "plain" end })
                ranma.bar { right = { "plain", "hako" } }"#,
            ),
        )
        .unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 100, 30);
        a.set_module_value("hako".into(), vec![Piece::new("hako ↑3", Style::Normal)]);
        a.set_module_value("plain".into(), vec![Piece::new("plain", Style::Normal)]);
        let at = a.module_index("hako").unwrap();
        assert_eq!(a.segment("hako")[0].click, Some(Click::Module(at)));
        assert_eq!(a.module_at(at).as_deref(), Some("hako"));
        assert_eq!(
            a.segment("plain")[0].click,
            None,
            "no on_click: not clickable"
        );
        let bar = a.bar_rect().unwrap();
        let (x, _) = a
            .bar_pieces(bar.w)
            .into_iter()
            .find(|(_, p)| p.text.contains("hako"))
            .unwrap();
        tap(&mut a, bar.x + x + 1, bar.y);
        let n: i64 = a.config.lua.load("return clicked").eval().unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn asks_paired_keys_and_a_push_call_the_plugin_back() {
        use crossterm::event::KeyCode;
        let mut a = app(None);
        lua(&mut a, AGENTS);
        lua(
            &mut a,
            r#"s:set { body = {
              { "row", id = "api", name = "api", keys = {
                  { "u", "update", function(row) table.insert(ran, "u " .. row) end,
                    all = { "U", function() table.insert(ran, "U") end } } } } } }
            s:ask { blocks = { { "text", "Remove it?", role = "urgent" } },
                    keys = { { "y", "remove", function(row, text) table.insert(ran, "y " .. row .. " " .. tostring(text)) end, role = "urgent" },
                             { "esc", "keep it", function() table.insert(ran, "kept") end } } }"#,
        );
        typed(&mut a, "u");
        assert!(ran(&a).is_empty(), "an ask takes only its keys");
        typed(&mut a, "y");
        typed(&mut a, "u");
        a.handle(AppEvent::Input(Event::Key(KeyEvent::new(
            KeyCode::Char('U'),
            crossterm::event::KeyModifiers::SHIFT,
        ))));
        assert_eq!(ran(&a), ["y api nil", "u api", "U"]);
        lua(
            &mut a,
            r#"ran = {}
            s:ask { input = { prefix = "+" }, keys = {
              { "enter", "add", function(row, text) table.insert(ran, "add " .. text) end } } }"#,
        );
        typed(&mut a, "me/x");
        key(&mut a, KeyCode::Enter);
        assert_eq!(ran(&a), ["add me/x"]);
        lua(
            &mut a,
            r#"ran = {}
            s:push { subtitle = "log", body = {
              { "row", id = "c1", name = "a commit", keys = { { "y", "copy", function(row) table.insert(ran, "copy " .. row) end } } } } }"#,
        );
        typed(&mut a, "y");
        key(&mut a, KeyCode::Esc);
        assert!(
            a.plugin_screen().is_some(),
            "esc went back, it did not close"
        );
        typed(&mut a, "u");
        assert_eq!(ran(&a), ["copy c1", "u api"], "back with the list's keys");
    }

    #[test]
    fn set_clears_a_status_subtitle_or_count_with_false() {
        let mut a = app(None);
        lua(&mut a, AGENTS);
        lua(
            &mut a,
            r#"s:set { status = { "2 failed", "urgent" }, subtitle = "sub", count = "3" }"#,
        );
        let sc = a.plugin_screen().expect("open");
        assert!(
            sc.screen.status.is_some() && sc.screen.subtitle.is_some() && sc.screen.count.is_some()
        );
        lua(
            &mut a,
            r#"s:set { status = false, subtitle = false, count = false }"#,
        );
        let sc = a.plugin_screen().expect("open");
        assert_eq!(sc.screen.status, None, "false clears the status");
        assert_eq!(sc.screen.subtitle, None);
        assert_eq!(sc.screen.count, None);
        lua(&mut a, r#"s:set { status = { "x" } } s:set { body = {} }"#);
        assert!(
            a.plugin_screen().expect("open").screen.status.is_some(),
            "a field :set does not name stays"
        );
    }

    #[test]
    fn a_push_answers_its_own_filter_and_closing_from_it_tells_the_plugin() {
        let mut a = app(None);
        lua(&mut a, AGENTS);
        lua(
            &mut a,
            r#"ran = {}
            s:push { subtitle = "browse", filter = "plugin",
              on_query = function(q) table.insert(ran, "query " .. q) end,
              on_back = function() table.insert(ran, "back") end,
              body = { { "row", id = "gitbar", name = "gitbar" } } }"#,
        );
        typed(&mut a, "/#git");
        a.screen_timers(std::time::Instant::now() + std::time::Duration::from_secs(1));
        assert_eq!(ran(&a), ["query #git"], "the pushed view's on_query");
        // esc leaves the filter, then the view: on_back says so.
        key(&mut a, crossterm::event::KeyCode::Esc);
        key(&mut a, crossterm::event::KeyCode::Esc);
        assert_eq!(ran(&a), ["query #git", "back"]);
        assert!(a.plugin_screen().is_some(), "back, not closed");
        lua(&mut a, r#"s:push { subtitle = "browse", body = {} }"#);
        // Another screen opening over the pushed view closes the screen: the
        // plugin hears it, though the push gave no on_close of its own.
        lua(&mut a, r#"ranma.screen { title = "other" }"#);
        assert_eq!(ran(&a), ["query #git", "back", "closed"]);
        lua(
            &mut a,
            r#"ran = {}
            local t = ranma.screen { title = "t" }
            local ok, err = pcall(t.push, t, { filter = "plugin" })
            table.insert(ran, tostring(ok) .. " " .. tostring(err))"#,
        );
        assert!(
            ran(&a)[0].starts_with("false") && ran(&a)[0].contains("needs `on_query`"),
            "{:?}",
            ran(&a)
        );
    }

    #[test]
    fn options_open_settings_on_the_plugins_group_and_esc_comes_back() {
        use crossterm::event::KeyCode;
        let config = crate::config::load_from(
            None,
            None,
            Some("ranma.option('agents.notify', { type = 'bool', default = true })"),
        )
        .unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 100, 30);
        lua(&mut a, AGENTS);
        typed(&mut a, "o");
        let st = a.settings_panel().expect("settings opened");
        assert_eq!(st.panel.entries.len(), 1, "only the plugin's group");
        assert_eq!(st.panel.scope.as_ref().unwrap().1, "agents");
        assert!(a.plugin_screen().is_none(), "one slot");
        key(&mut a, KeyCode::Esc);
        assert!(a.settings_panel().is_none());
        assert_eq!(
            a.plugin_screen().unwrap().screen.title,
            "agents",
            "back to the screen"
        );
        // `settings` with the screen open moves the keyboard; closed, it
        // opens settings.
        a.run_action(crate::action::Action::Settings);
        assert!(a.plugin_screen().is_some() && !a.slot_has_keys());
        key(&mut a, KeyCode::Esc);
        assert!(a.plugin_screen().is_some(), "esc went to the pane");
        a.run_action(crate::action::Action::Settings);
        assert!(a.slot_has_keys());
        key(&mut a, KeyCode::Esc);
        assert_eq!(ran(&a).last().unwrap(), "closed");
        a.run_action(crate::action::Action::Settings);
        assert!(a.settings_panel().is_some());
    }

    fn mouse_down(a: &mut App, x: u16, y: u16) {
        a.handle(AppEvent::Input(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })));
    }

    #[test]
    fn a_lua_toast_takes_an_icon_in_a_style_and_a_detail() {
        let mut a = app(None);
        lua(
            &mut a,
            r#"
            ranma.toast("built", { icon = "✓", icon_style = "dim", detail = "workspace 3 · vps" })
            ranma.toast("plain icon", { icon = "!" })
            ranma.toast("odd", { icon = "?", icon_style = "no-such-role" })
            "#,
        );
        let shown = a.toast_layout();
        let find = |text: &str| shown.iter().find(|(t, _, _)| t.text == text).unwrap().0;
        let built = find("built");
        assert_eq!(built.detail.as_deref(), Some("workspace 3 · vps"));
        assert_eq!(
            built.icon,
            Some(crate::toast::Icon {
                text: "✓".into(),
                style: crate::bar::Style::Dim
            })
        );
        assert_eq!(
            find("plain icon").icon.as_ref().unwrap().style,
            crate::bar::Style::Accent,
            "accent unless it says"
        );
        assert_eq!(
            find("odd").icon.as_ref().unwrap().style,
            crate::bar::Style::Normal,
            "a style the theme does not have draws normal, as a module's"
        );
        let err = |src: &str| {
            a.config.lua.set_app_data(crate::config::Runtime::default());
            let e = a.config.lua.load(src).exec().unwrap_err().to_string();
            a.config.lua.remove_app_data::<crate::config::Runtime>();
            e
        };
        assert!(
            err(r#"ranma.toast("x", { icon_style = "dim" })"#)
                .contains("icon_style without an icon"),
        );
        assert!(err(r#"ranma.toast("x", { detail = 3 })"#).contains("bad `detail` (integer)"));
        assert!(err(r#"ranma.toast("x", { detial = "y" })"#).contains("unknown option `detial`"));
    }

    #[test]
    fn a_lua_toast_runs_its_on_click_when_clicked() {
        let mut a = app(None);
        lua(
            &mut a,
            r#"
            ran = {}
            ranma.toast("plain")
            ranma.toast("agent done", { on_click = function() table.insert(ran, "clicked") end })
            "#,
        );
        let at = |a: &App, text: &str| {
            a.toast_layout()
                .iter()
                .find(|(t, _, _)| t.text == text)
                .map(|(_, r, _)| (r.x + 1, r.y + 1))
        };
        // A toast without one is only dismissed.
        let (x, y) = at(&a, "plain").unwrap();
        mouse_down(&mut a, x, y);
        assert!(at(&a, "plain").is_none());
        assert!(ran(&a).is_empty());
        let (x, y) = at(&a, "agent done").unwrap();
        mouse_down(&mut a, x, y);
        assert!(at(&a, "agent done").is_none(), "dismissed as well");
        assert_eq!(ran(&a), vec!["clicked"]);
        assert!(a.toast_clicks.is_empty());
    }

    #[test]
    fn the_pointer_on_a_toast_stops_its_time() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let moved = |a: &mut App, (x, y): (u16, u16)| {
            a.handle(AppEvent::Input(Event::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })))
        };
        let on = |a: &App| {
            let r = a.toast_layout()[0].1;
            (r.x + 1, r.y + 1)
        };
        let held = |a: &App| !a.toasts.is_empty() && a.toasts.next_expiry().is_none();
        let mut a = app(None);
        lua(&mut a, r#"ranma.toast("one") ranma.toast("two")"#);
        assert!(!held(&a), "only the pointer moving there");
        let at = on(&a);
        moved(&mut a, at);
        assert!(held(&a));
        a.run_timers(Instant::now() + Duration::from_secs(60));
        assert_eq!(a.toasts.len(), 2, "a minute on, still there");
        moved(&mut a, (0, 20));
        assert!(!held(&a), "off it");
        // What says the pointer is no longer there without it moving.
        for ev in [
            Event::FocusLost,
            Event::Resize(80, 24),
            Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)),
        ] {
            moved(&mut a, at);
            assert!(held(&a));
            a.handle(AppEvent::Input(ev));
            assert!(!held(&a));
        }
        // Clicked away: the next one moves up under the pointer, then none.
        moved(&mut a, at);
        mouse_down(&mut a, at.0, at.1);
        assert_eq!(a.toasts.len(), 1);
        assert!(held(&a));
        mouse_down(&mut a, at.0, at.1);
        lua(&mut a, r#"ranma.toast("three")"#);
        assert!(!held(&a));

        let mut a = app(Some("ranma.set { toasts = { pause_on_hover = false } }"));
        lua(&mut a, r#"ranma.toast("one")"#);
        let at = on(&a);
        moved(&mut a, at);
        assert!(!held(&a), "turned off");
    }

    #[test]
    fn only_shown_toasts_keep_their_on_click() {
        let mut a = app(None);
        lua(
            &mut a,
            r#"for i = 1, 8 do ranma.toast("t" .. i, { on_click = function() end }) end"#,
        );
        assert_eq!(a.toast_clicks.len(), crate::toast::MAX_SHOWN);
        lua(
            &mut a,
            r#"ranma.toast("   ", { on_click = function() end })"#,
        );
        assert_eq!(
            a.toast_clicks.len(),
            crate::toast::MAX_SHOWN,
            "a blank toast is none"
        );
    }

    fn leader_then(a: &mut App, c: char) {
        use crossterm::event::{KeyCode, KeyModifiers};
        a.handle(AppEvent::Input(Event::Key(KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::CONTROL,
        ))));
        key(a, KeyCode::Char(c));
    }

    #[test]
    fn a_screen_hands_the_keyboard_to_the_panes_and_takes_it_back() {
        use crossterm::event::KeyCode;
        let mut a = app(None);
        with_pane(&mut a, 1);
        lua(&mut a, AGENTS);
        assert!(a.slot_has_keys(), "a screen opens with the keyboard");
        let (x, y, _, _) = a.slot_rect().unwrap();
        assert!(x > 2, "the screen leaves the left side to the panes");

        // A click on a pane: the screen stays, its keys stop reaching it.
        mouse_down(&mut a, 2, 3);
        assert!(a.plugin_screen().is_some() && !a.slot_has_keys());
        typed(&mut a, "nq");
        key(&mut a, KeyCode::Esc);
        assert!(a.plugin_screen().is_some(), "esc and q went to the pane");
        assert!(ran(&a).is_empty(), "{:?}", ran(&a));

        // A click on the screen takes the keyboard back.
        mouse_down(&mut a, x + 1, y + 1);
        assert!(a.slot_has_keys());
        typed(&mut a, "n");
        assert_eq!(ran(&a), ["new api"]);

        // leader p moves it either way; the leader never reaches the screen.
        leader_then(&mut a, 'p');
        assert!(a.plugin_screen().is_some() && !a.slot_has_keys());
        leader_then(&mut a, 'p');
        assert!(a.slot_has_keys());

        // Focus moving to another workspace takes the keyboard with it.
        a.run_action("workspace 2".parse().unwrap());
        assert!(a.plugin_screen().is_some() && !a.slot_has_keys());
    }

    #[test]
    fn q_closes_a_screen_unless_the_plugin_binds_it() {
        let mut a = app(None);
        lua(&mut a, AGENTS);
        typed(&mut a, "q");
        assert!(a.plugin_screen().is_none());
        assert_eq!(ran(&a), ["closed"]);
        lua(
            &mut a,
            r#"ran = {}
            ranma.screen { title = "q", keys = { { "q", "quit", function() table.insert(ran, "own q") end } },
              body = { { "row", id = "r", name = "r" } } }"#,
        );
        typed(&mut a, "q");
        assert!(a.plugin_screen().is_some(), "the plugin's own q");
        assert_eq!(ran(&a), ["own q"]);
    }

    #[test]
    fn settings_hands_the_keyboard_to_the_panes() {
        use crossterm::event::KeyCode;
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.run_action(crate::action::Action::Settings);
        assert!(a.settings_panel().is_some() && a.slot_has_keys());
        mouse_down(&mut a, 1, 3);
        assert!(!a.slot_has_keys());
        typed(&mut a, "q");
        key(&mut a, KeyCode::Esc);
        assert!(a.settings_panel().is_some(), "q and esc went to the pane");
        let (x, y, _, _) = a.slot_rect().unwrap();
        mouse_down(&mut a, x + 1, y + 1);
        typed(&mut a, "q");
        assert!(a.settings_panel().is_none(), "q closes it again");
    }

    fn mouse_at(a: &mut App, kind: MouseEventKind, x: u16, y: u16) {
        a.handle(AppEvent::Input(Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })));
    }

    /// Where `text` is drawn in the slot: (x, y) of its first character.
    fn in_slot(a: &App, text: &str) -> (u16, u16) {
        let g = a.slot_grid().unwrap();
        for y in 0..g.h {
            let row: String = (0..g.w)
                .map(|x| g.get(x, y).map_or(' ', |c| c.ch))
                .collect();
            if let Some(i) = row.find(text) {
                return (row[..i].chars().count() as u16, y);
            }
        }
        panic!("{text:?} is not in the slot");
    }

    #[test]
    fn text_in_a_plugin_screen_is_selected_and_copied_with_the_mouse() {
        use crossterm::event::KeyCode;
        let mut a = app(None);
        with_pane(&mut a, 1);
        lua(&mut a, AGENTS);
        let (x, y) = in_slot(&a, "api · claude");
        let last = x + "api · claude".chars().count() as u16 - 1;
        let osc = |t: &str| {
            let mut v = b"\x1b]52;c;".to_vec();
            v.extend_from_slice(super::copy::base64(t.as_bytes()).as_bytes());
            v.push(0x07);
            v
        };
        // What went to the host's clipboard (the title goes out too).
        let copies = |a: &App| -> Vec<Vec<u8>> {
            a.host_out
                .iter()
                .filter(|b| b.starts_with(b"\x1b]52;"))
                .cloned()
                .collect()
        };

        // A plain click picks the row, as before, and copies nothing.
        a.host_out.clear();
        mouse_down(&mut a, x, y);
        mouse_at(&mut a, MouseEventKind::Up(MouseButton::Left), x, y);
        assert_eq!(
            a.plugin_screen().unwrap().screen.sel.as_deref(),
            Some("api")
        );
        assert!(copies(&a).is_empty());
        assert!(a.slot_selected(&a.slot_grid().unwrap()).is_empty());

        // A drag selects what it crosses and the release copies it.
        mouse_down(&mut a, x, y);
        mouse_at(&mut a, MouseEventKind::Drag(MouseButton::Left), last, y);
        assert_eq!(a.slot_selected(&a.slot_grid().unwrap()), [(y, x, last)]);
        mouse_at(&mut a, MouseEventKind::Up(MouseButton::Left), last, y);
        assert_eq!(copies(&a), [osc("api · claude")]);
        assert_eq!(a.status.as_deref(), Some("copied 12 characters"));
        assert!(a.slot_has_keys());

        // A key puts the highlight away (and still reaches the screen).
        typed(&mut a, "n");
        assert!(a.slot_selected(&a.slot_grid().unwrap()).is_empty());
        assert_eq!(ran(&a), ["new api"]);

        // Dragged out over the pane, it stays the slot's: clamped to the
        // frame, and the pane neither takes the keyboard nor a selection.
        a.host_out.clear();
        let (sx, _, _, _) = a.slot_rect().unwrap();
        mouse_down(&mut a, last, y);
        mouse_at(&mut a, MouseEventKind::Drag(MouseButton::Left), 1, y);
        mouse_at(&mut a, MouseEventKind::Up(MouseButton::Left), 1, y);
        assert!(a.slot_has_keys(), "the drag never left the slot");
        assert!(a.selection_pane.is_none());
        let (_, from, _) = a.slot_selected(&a.slot_grid().unwrap())[0];
        assert_eq!(from, sx + 1, "the frame is not part of it");
        assert_eq!(copies(&a).len(), 1);

        // A double click takes the word.
        a.host_out.clear();
        for _ in 0..2 {
            mouse_down(&mut a, x + 1, y);
            mouse_at(&mut a, MouseEventKind::Up(MouseButton::Left), x + 1, y);
        }
        assert_eq!(copies(&a), [osc("api")]);

        // Esc still closes the screen; the selection goes with it.
        key(&mut a, KeyCode::Esc);
        assert!(a.plugin_screen().is_none());
        assert!(a.slot_grid().is_none());
    }

    #[test]
    fn an_explicit_exit_false_keeps_wm_mode_when_sticky_is_off() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut a = app(Some(
            r#"
            ranma.set { wm_mode = { sticky = false } }
            ranma.bind("shift+left", "resize left", { exit = false })
            ranma.bind("x", function() end)
            ranma.bind("y", "equalize", { exit = true })
            "#,
        ));
        let press = |a: &mut App, code: KeyCode, m: KeyModifiers| {
            a.handle(AppEvent::Input(Event::Key(KeyEvent::new(code, m))));
        };
        a.set_mode(Mode::Wm);
        press(&mut a, KeyCode::Left, KeyModifiers::SHIFT);
        assert_eq!(a.mode, Mode::Wm, "exit = false stays, sticky or not");
        press(&mut a, KeyCode::Left, KeyModifiers::SHIFT);
        assert_eq!(a.mode, Mode::Wm);
        press(&mut a, KeyCode::Char('x'), KeyModifiers::NONE);
        assert_eq!(
            a.mode,
            Mode::Normal,
            "unset: one-shot, as sticky = false says"
        );
        // And the other way: exit = true ends a sticky mode.
        let mut a = app(Some(r#"ranma.bind("y", "equalize", { exit = true })"#));
        a.set_mode(Mode::Wm);
        press(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
        assert_eq!(a.mode, Mode::Normal);
    }

    #[test]
    fn ranma_copy_puts_text_on_the_terminals_clipboard() {
        let mut a = app(None);
        lua(&mut a, "ranma.copy('hi')");
        assert_eq!(
            a.host_out.last().map(Vec::as_slice),
            Some(&b"\x1b]52;c;aGk=\x07"[..])
        );
    }

    #[test]
    fn pane_numbers_focus_the_pane_typed_and_any_other_key_puts_them_away() {
        use crossterm::event::KeyCode;
        let mut a = app(None);
        for id in 1..=3 {
            with_pane(&mut a, id);
        }
        a.relayout();
        a.run_action(Action::DisplayPanes);
        let n = a.pane_numbers().expect("shown");
        assert_eq!(
            n.panes.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
            vec!["1", "2", "3"]
        );
        // Drawn large: a five-row digit is a run of filled cells in each pane.
        let views = a.frame().views;
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        t.draw(|f| {
            crate::render::draw(f, &a);
        })
        .unwrap();
        let buf = t.backend().buffer().clone();
        for v in &views {
            let filled = (v.inner.y..v.inner.y + v.inner.h)
                .flat_map(|y| (v.inner.x..v.inner.x + v.inner.w).map(move |x| (x, y)))
                .filter(|&(x, y)| buf[(x, y)].bg != ratatui::style::Color::Reset)
                .count();
            assert!(filled >= 5, "pane {} has its number: {filled}", v.id);
        }
        let first = views[0].id;
        key(&mut a, KeyCode::Char('1'));
        assert!(a.pane_numbers().is_none());
        assert_eq!(a.focused(), Some(first));

        a.run_action(Action::DisplayPanes);
        key(&mut a, KeyCode::Char('x'));
        assert!(a.pane_numbers().is_none(), "any other key puts them away");
        assert_eq!(a.focused(), Some(first));
        a.run_action(Action::DisplayPanes);
        key(&mut a, KeyCode::Char('7'));
        assert!(a.pane_numbers().is_none());
        assert!(a.status.as_deref().is_some_and(|s| s.contains("no pane 7")));
    }

    #[test]
    fn last_goes_back_to_the_workspace_and_the_pane_before() {
        let mut a = app(None);
        for id in 1..=2 {
            with_pane(&mut a, id);
        }
        a.after_event();
        a.run_action("workspace last".parse().unwrap());
        assert_eq!(a.current, 1, "nothing to go back to yet");
        a.run_action("workspace 3".parse().unwrap());
        a.after_event();
        a.run_action("workspace 5".parse().unwrap());
        a.after_event();
        a.run_action("workspace last".parse().unwrap());
        a.after_event();
        assert_eq!(a.current, 3);
        a.run_action("workspace last".parse().unwrap());
        a.after_event();
        assert_eq!(a.current, 5, "and forth");
        a.run_action("workspace 1".parse().unwrap());
        a.after_event();

        // Focus moved by anything counts: here, a pane focused directly.
        assert_eq!(a.focused(), Some(2));
        a.focus(1);
        a.after_event();
        a.run_action("focus last".parse().unwrap());
        a.after_event();
        assert_eq!(a.focused(), Some(2));
        a.run_action("focus last".parse().unwrap());
        a.after_event();
        assert_eq!(a.focused(), Some(1));
        // A workspace switch is not a pane change.
        assert_eq!(a.active().last_pane, Some(2));
    }

    #[test]
    fn activity_marks_a_workspace_not_shown_until_it_is() {
        let mut a = app(Some("ranma.set { monitor_activity = true }"));
        with_pane(&mut a, 1);
        with_pane_in(&mut a, 2, 7);
        a.mark_activity(1, false);
        assert!(
            !a.workspaces[&1].activity,
            "the shown workspace is never marked"
        );
        a.mark_activity(7, false);
        assert!(a.workspaces[&2].activity);
        let list = a.workspace_list();
        assert!(list.iter().any(|w| w.0 == 2 && w.4));
        a.run_action("workspace 2".parse().unwrap());
        assert!(!a.workspaces[&2].activity, "seen");

        let mut off = app(None);
        with_pane_in(&mut off, 2, 7);
        off.mark_activity(7, false);
        assert!(!off.workspaces[&2].activity, "off by default");
    }

    #[test]
    fn a_watched_pane_that_goes_quiet_says_so_once_per_burst() {
        let mut a = app(Some("ranma.set { monitor_silence = 3 }"));
        with_pane(&mut a, 1);
        a.run_action("monitor_silence".parse().unwrap());
        assert_eq!(a.silence.get(&1).map(|s| s.0), Some(Duration::from_secs(3)));
        a.run_action("workspace 2".parse().unwrap());
        // Watched, but quiet from the start: nothing to report.
        let t0 = Instant::now();
        a.check_silence(t0 + Duration::from_secs(60));
        assert!(a.toasts.is_empty());
        a.note_printed(1);
        assert!(a.silence_due.is_some());
        let printed = a.silence[&1].1.unwrap();
        a.check_silence(printed + Duration::from_secs(2));
        assert!(a.toasts.is_empty(), "not quiet long enough");
        a.check_silence(printed + Duration::from_secs(3));
        assert_eq!(a.toasts.len(), 1);
        assert!(
            a.workspaces[&1].urgent,
            "out of sight, its workspace is marked"
        );
        a.check_silence(printed + Duration::from_secs(30));
        assert_eq!(a.toasts.len(), 1, "once per burst");
        assert!(a.silence_due.is_none(), "nothing to wake for");

        a.run_action("workspace 1".parse().unwrap());
        a.run_action("monitor_silence".parse().unwrap());
        assert!(a.silence.is_empty(), "bare toggles off");
        a.run_action("monitor_silence 30".parse().unwrap());
        assert_eq!(a.silence[&1].0, Duration::from_secs(30));
        a.run_action("monitor_silence off".parse().unwrap());
        assert!(a.silence.is_empty());
        assert!("monitor_silence 0".parse::<Action>().is_err());
    }

    /// Feed the app its own events until `done` says so (real panes, real
    /// processes), or fail after a few seconds.
    fn pump(a: &mut App, rx: &std::sync::mpsc::Receiver<AppEvent>, done: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done(a) {
            let left = end.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out");
            if let Ok(ev) = rx.recv_timeout(left.min(Duration::from_millis(50))) {
                a.handle(ev);
            }
        }
    }

    #[test]
    fn screen_change_fires_as_a_pane_enters_and_leaves_the_alternate_screen() {
        let config = crate::config::load_from(
            None,
            None,
            Some(
                r#"
                seen = {}
                ranma.on("screen_change", function(e)
                  seen[#seen + 1] = tostring(e.alt) .. ":" .. tostring(e.visible)
                end)
                "#,
            ),
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.run_action(
            r"exec printf '\033[?1049h'; sleep 0.3; printf '\033[?1049l'; sleep 30"
                .parse()
                .unwrap(),
        );
        let seen = |a: &App| -> Vec<String> {
            let t: mlua::Table = a.config.lua.globals().get("seen").unwrap();
            t.sequence_values::<String>().map(|v| v.unwrap()).collect()
        };
        // No frames are drawn here: each event is followed by what a frame
        // does first, or the pane sends one wakeup and then none.
        let end = Instant::now() + Duration::from_secs(5);
        while seen(&a).len() < 2 {
            assert!(Instant::now() < end, "timed out: {:?}", seen(&a));
            if let Ok(ev) = rx.recv_timeout(Duration::from_millis(50)) {
                a.handle(ev);
                a.begin_frame();
            }
        }
        assert_eq!(seen(&a), ["true:true", "false:true"]);
    }

    #[test]
    fn a_mode_that_passes_hands_its_unbound_modified_keys_to_the_program() {
        use crossterm::event::{KeyCode as C, KeyModifiers as M};
        let config = crate::config::load_from(
            None,
            None,
            Some(r#"ranma.mode("vi", { pass = "modified", binds = { h = "send left" } })"#),
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        // Prints each byte it gets, as it gets it, after saying it is ready.
        // It says so itself: waiting for the pane's program to be named
        // python3 never ended on macOS, where python3 runs as `Python`.
        a.run_action(
            r#"exec python3 -u -c "import sys,tty;tty.setraw(0);print('ready:',end=' ',flush=True);[print(repr(sys.stdin.read(1)),end=' ',flush=True) for _ in iter(int,1)]""#
                .parse()
                .unwrap(),
        );
        pump(&mut a, &rx, |a| screen(a).join("\n").contains("ready:"));
        a.run_action("mode vi".parse().unwrap());
        let press = |a: &mut App, code, mods| {
            a.handle(AppEvent::Input(Event::Key(KeyEvent::new(code, mods))));
        };
        press(&mut a, C::Char('q'), M::NONE);
        press(&mut a, C::Char('f'), M::ALT);
        press(&mut a, C::Char('h'), M::NONE);
        press(&mut a, C::Char('x'), M::NONE);
        press(&mut a, C::Char('r'), M::CONTROL);
        pump(&mut a, &rx, |a| screen(a).join("\n").contains(r"'\x12'"));
        let s = screen(&a).join("\n");
        // alt+f is ESC f; h is the mode's (left: ESC [ D); ctrl+r is 0x12.
        assert!(s.contains(r"'\x1b' 'f'"), "{s}");
        assert!(s.contains(r"'\x1b' '[' 'D'"), "{s}");
        assert!(
            !s.contains("'q'") && !s.contains("'x'"),
            "plain letters stay swallowed: {s}"
        );
        assert_eq!(a.user_mode.as_deref(), Some("vi"), "and the mode stays");
    }

    #[test]
    fn mode_change_hears_copy_mode_start_and_end() {
        // vi.ranma entered copy mode from its NORMAL and never heard it end,
        // so it believed NORMAL was still on and left the pane modeless.
        let config = crate::config::load_from(
            None,
            None,
            Some(
                r#"
                seen = {}
                ranma.mode("vi", { binds = { h = "send left" } })
                ranma.on("mode_change", function(e) seen[#seen + 1] = e.mode end)
                "#,
            ),
        )
        .unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.run_action("exec sleep 30".parse().unwrap());
        // Each as its own input, as a key would be: after_event reports.
        a.run_action("mode vi".parse().unwrap());
        a.after_event();
        a.run_action(Action::CopyMode);
        a.after_event();
        assert_eq!(a.user_mode, None, "copy mode left the user mode");
        key(&mut a, crossterm::event::KeyCode::Esc);
        let seen: Vec<String> = {
            let t: mlua::Table = a.config.lua.globals().get("seen").unwrap();
            t.sequence_values::<String>().map(|v| v.unwrap()).collect()
        };
        assert_eq!(seen, ["vi", "copy", "normal"]);
    }

    #[test]
    fn a_user_mode_sets_the_cursor_shape_only_while_it_is_on() {
        let mut a = app(Some(
            r#"ranma.mode("vi", { cursor = "bar", binds = { h = "send left" } })
               ranma.mode("plain", { binds = { h = "send left" } })"#,
        ));
        assert_eq!(a.user_mode_cursor(), None);
        a.run_action("mode vi".parse().unwrap());
        assert_eq!(a.user_mode_cursor(), Some(CursorShape::Beam));
        a.run_action("mode plain".parse().unwrap());
        assert_eq!(
            a.user_mode_cursor(),
            None,
            "a mode without one keeps the program's"
        );
        a.run_action(Action::ExitMode);
        assert_eq!(a.user_mode_cursor(), None);
    }

    /// Board 01 of the scrolling handoff: four columns on 120 cells (zsh ⅓,
    /// nvim ½, btop over logs ⅓, claude ½), the view at 0, nvim focused.
    fn strip_board() -> (App, std::sync::mpsc::Receiver<AppEvent>, Vec<PaneId>) {
        let config = crate::config::load_from(
            None,
            None,
            Some(r#"ranma.set { layout = "scrolling", scroll_width = "1/3" }"#),
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 120, 31);
        let mut ids = Vec::new();
        let open = |a: &mut App, word: &str, how: &str| {
            a.run_action(
                format!("{how} printf '\\033]2;{word}\\007{word} here'; sleep 30")
                    .parse()
                    .unwrap(),
            );
            a.focused().unwrap()
        };
        for word in ["zsh", "nvim", "btop", "claude"] {
            ids.push(open(&mut a, word, "exec"));
        }
        a.focus(ids[2]);
        a.run_action("new_pane down".parse().unwrap());
        let logs = a.focused().unwrap();
        a.panes
            .get_mut(&logs)
            .unwrap()
            .write(b"printf '\\033]2;logs\\007'\n".to_vec());
        ids.insert(3, logs);
        let tree = &mut a.active_mut().tree;
        tree.set_column_weight(1, 0.5);
        tree.set_column_weight(3, 0.5);
        tree.set_view(0);
        a.focus(ids[1]);
        a.relayout();
        pump(&mut a, &rx, |a| {
            let s = screen(a).join("\n");
            ["zsh", "nvim", "btop"]
                .iter()
                .all(|w| s.contains(&format!("{w} here")))
                && a.border_title(ids[2]).contains("btop")
                // The tests read the first pane's title too; under a loaded
                // machine it lagged the others (a flaky pre-push).
                && a.border_title(ids[0]).contains("zsh")
        });
        (a, rx, ids)
    }

    /// The cell at (x, y) of a screen as `screen` returns it.
    fn cell(s: &[String], x: usize, y: usize) -> char {
        s[y].chars().nth(x).unwrap_or(' ')
    }

    #[test]
    fn a_strip_scrolls_to_the_focused_column_and_shows_what_is_beyond() {
        let (mut a, rx, ids) = strip_board();
        let s = screen(&a);
        // View at 0: the strip starts here (solid), and to the right the third
        // column peeks, cut at the dotted rule: › 2, btop · logs and claude.
        assert!(s[0].starts_with("╭ zsh "), "{}", s[0]);
        assert_eq!(cell(&s, 119, 0), '┊');
        assert_eq!((cell(&s, 119, 14), cell(&s, 119, 15)), ('›', '2'));
        assert!(s[1].contains("btop here"), "the peek shows what is there");
        let f = a.frame();
        assert_eq!(
            f.peeks.iter().map(|p| p.id).collect::<Vec<_>>(),
            [ids[2], ids[3]]
        );
        assert!(f.views.iter().all(|v| v.outer.right() <= 120));
        assert_eq!(f.edges.len(), 1);
        // pane_strip, board 06: a chip per column, its ground the view.
        let chips: Vec<(String, crate::bar::Style)> = a
            .segment("pane_strip")
            .into_iter()
            .filter(|p| p.text != " ")
            .map(|p| (p.text.trim().to_string(), p.style))
            .collect();
        let styles: Vec<crate::bar::Style> = chips.iter().map(|c| c.1).collect();
        assert_eq!(
            styles,
            [
                crate::bar::Style::TabInactive,
                crate::bar::Style::TabActive,
                crate::bar::Style::TabPeek,
                crate::bar::Style::Dim,
            ]
        );
        assert!(
            chips[2].0.contains(" · "),
            "a stack is one chip: {}",
            chips[2].0
        );
        // Nothing resized to make room: claude, off screen, keeps its width.
        let claude = f.hidden.iter().find(|(id, _)| *id == ids[4]).unwrap().1;
        assert_eq!(claude.w, 58, "½ of 120, less its border");

        // → → : claude, the view 80 cells along and no further.
        a.run_action("focus right".parse().unwrap());
        a.run_action("focus right".parse().unwrap());
        assert_eq!(a.focused(), Some(ids[4]));
        assert_eq!(a.active().tree.view(), 80);
        pump(&mut a, &rx, |a| a.border_title(ids[1]).contains("nvim"));
        let s = screen(&a);
        assert_eq!(cell(&s, 0, 0), '┊');
        assert_eq!((cell(&s, 0, 14), cell(&s, 0, 15)), ('‹', '2'));
        assert_eq!(cell(&s, 119, 0), '╮', "the end of the strip: solid");
        // A left peek names itself: its title moved into what shows.
        let peek: String = s[0].chars().take(20).collect();
        assert!(peek.contains(" nvim ") && peek.ends_with("─╮"), "{peek}");

        // A click on a peek focuses it, and the view scrolls to it.
        a.handle(AppEvent::Input(Event::Mouse(
            crossterm::event::MouseEvent {
                kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column: 5,
                row: 5,
                modifiers: crossterm::event::KeyModifiers::NONE,
            },
        )));
        assert_eq!(a.focused(), Some(ids[1]));
        assert_eq!(a.active().tree.view(), 40);
    }

    #[test]
    fn strip_keys_join_leave_widen_and_move_columns() {
        let (mut a, _rx, ids) = strip_board();
        let cols = |a: &App| -> Vec<Vec<PaneId>> {
            (0..a.active().tree.columns().len())
                .map(|i| a.active().tree.column_panes(i))
                .collect()
        };
        assert_eq!(
            cols(&a),
            [
                vec![ids[0]],
                vec![ids[1]],
                vec![ids[2], ids[3]],
                vec![ids[4]]
            ]
        );
        // nvim, alone, joins zsh's column; then leaves it again.
        a.run_action("consume_or_expel left".parse().unwrap());
        assert_eq!(cols(&a)[0], [ids[0], ids[1]]);
        a.run_action("consume_or_expel right".parse().unwrap());
        assert_eq!(cols(&a)[..2], [vec![ids[0]], vec![ids[1]]]);
        // Widths step through the stops (40 · 60 · 80 at 120) and full.
        let width = |a: &App| a.active().tree.column_weight(1).unwrap();
        assert_eq!(
            width(&a),
            1.0 / 3.0,
            "a column leaving is scroll_width wide"
        );
        a.run_action("column_width next".parse().unwrap());
        assert_eq!(width(&a), 0.5);
        a.run_action("column_width full".parse().unwrap());
        assert_eq!(width(&a), 1.0);
        a.run_action("column_width full".parse().unwrap());
        assert_eq!(width(&a), 0.5, "back to what it had");
        a.run_action("resize right 3".parse().unwrap());
        assert_eq!(width(&a), 63.0, "sized by hand: cells");
        // The column moves along the strip, and new panes open beside it.
        a.run_action("move right".parse().unwrap());
        assert_eq!(cols(&a)[2], [ids[1]]);
        a.run_action("new_pane".parse().unwrap());
        assert_eq!(cols(&a)[3], [a.focused().unwrap()]);
        // What has no meaning here says so.
        a.run_action(Action::ToggleSplit);
        assert!(a.status.as_deref().unwrap().contains("toggle_split"));
        a.config.settings.layout = Layout::Dwindle;
        a.relayout();
        a.run_action("center_column".parse().unwrap());
        assert!(!a.active().tree.is_strip(), "out of the strip");
    }

    #[test]
    fn a_failed_command_stays_with_its_status_and_enter_runs_it_again() {
        use crossterm::event::KeyCode;
        let config = crate::config::load_from(
            None,
            None,
            Some(r#"ranma.set { remain_on_exit = "failed" }"#),
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.run_action("exec echo built; exit 3".parse().unwrap());
        let id = a.focused().expect("a pane");
        pump(&mut a, &rx, |a| a.dead.contains_key(&id));
        assert_eq!(a.dead[&id], Some(3));
        assert!(a.panes.contains_key(&id), "it stayed");
        let text: String = screen(&a).join("\n");
        assert!(text.contains("built"), "what it printed is still there");
        assert!(text.contains("[exited 3]"), "{text}");
        // Keys other than Enter and q go nowhere.
        key(&mut a, KeyCode::Char('x'));
        assert!(a.dead.contains_key(&id));
        key(&mut a, KeyCode::Enter);
        assert!(!a.dead.contains_key(&id), "running again");
        pump(&mut a, &rx, |a| a.dead.contains_key(&id));
        key(&mut a, KeyCode::Char('q'));
        assert!(!a.panes.contains_key(&id), "q closes it");

        // A command that succeeded closes, with "failed".
        a.run_action("exec true".parse().unwrap());
        let ok = a.focused().expect("a pane");
        pump(&mut a, &rx, |a| !a.panes.contains_key(&ok));
        assert!(!a.dead.contains_key(&ok));
    }

    #[test]
    fn a_shell_line_from_the_palette_runs_in_a_float_that_stays() {
        use crossterm::event::KeyCode;
        // The default, `remain_on_exit = "off"`: it stays anyway.
        let config = crate::config::load_from(None, None, None).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.open_pane(Some("sleep 30")).unwrap();
        let tile = a.focused().expect("a tile");
        a.set_mode(Mode::Wm);
        a.run_action(Action::CommandPalette);
        typed(&mut a, "!echo one | tr o 0");
        let (spec, ..) = a.picker_spec().expect("open");
        assert_eq!(
            (spec.prompt.as_str(), spec.query.as_str(), spec.caret),
            ("!", "echo one | tr o 0", Some(17))
        );
        assert_eq!(
            spec.rows,
            [crate::pickerview::Row::Run {
                line: "echo one | tr o 0".into()
            }]
        );
        assert_eq!(spec.count, "", "no list to count");
        key(&mut a, KeyCode::Enter);
        assert!(a.picker.is_none());
        assert_eq!(a.mode, Mode::Normal, "its keys are the command's");
        let id = a.focused().expect("the float");
        assert_ne!(id, tile);
        assert!(a.active().is_floating(id));
        assert_eq!(a.focused_title(), Some("echo one | tr o 0"));
        pump(&mut a, &rx, |a| a.dead.contains_key(&id));
        let text = screen(&a).join("\n");
        assert!(
            text.contains("0ne") && text.contains("[exited 0]"),
            "{text}"
        );
        // Run again, it stays again.
        key(&mut a, KeyCode::Enter);
        assert!(!a.dead.contains_key(&id));
        pump(&mut a, &rx, |a| a.dead.contains_key(&id));
        key(&mut a, KeyCode::Char('q'));
        assert!(!a.panes.contains_key(&id));
        assert!(a.kept.is_empty());
        assert_eq!(a.focused(), Some(tile), "focus is back");

        // Alone, it is a shell, and that closes when it ends.
        a.config.settings.shell = Some("true".into());
        a.run_action(Action::CommandPalette);
        typed(&mut a, "!");
        key(&mut a, KeyCode::Enter);
        let sh = a.focused().expect("a shell");
        assert!(a.active().is_floating(sh));
        assert_eq!(a.panes[&sh].command, None);
        pump(&mut a, &rx, |a| !a.panes.contains_key(&sh));
        assert_eq!(a.focused(), Some(tile));
    }

    #[test]
    fn copies_become_buffers_and_the_picker_pastes_one() {
        let mut a = app(None);
        a.run_action(Action::ChooseBuffer);
        assert!(a.picker.is_none());
        assert_eq!(a.status.as_deref(), Some("nothing copied yet"));
        a.set_host_clipboard("first", "lua", None);
        a.set_host_clipboard("make test\ncargo build", "lua", None);
        a.run_action(Action::ChooseBuffer);
        let items = a.picker.as_ref().expect("open").visible();
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["make test↵cargo build", "first"]);
        assert_eq!(
            items[1].target,
            crate::picker::Target::Run("paste_buffer 2".into())
        );
        a.picker = None;
        a.run_action("paste_buffer 9".parse().unwrap());
        assert_eq!(a.status.as_deref(), Some("only 2 copies kept"));
    }

    #[test]
    fn pipe_pane_sends_a_panes_output_into_a_command() {
        let (tx, rx) = std::sync::mpsc::channel();
        let config = crate::config::load_from(None, None, None).unwrap();
        let mut a = App::new(config, tx, 80, 24);
        let dir = std::env::temp_dir().join(format!("ranma-pipe-app-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out");
        a.run_action("exec sleep 0.3; printf piped-out; sleep 2".parse().unwrap());
        let id = a.focused().unwrap();
        a.run_action(Action::PipePane(Some(crate::action::PipeTarget::Command(
            format!("cat > {}", out.display()),
        ))));
        assert!(a.pipes.contains_key(&id), "{:?}", a.status);
        pump(&mut a, &rx, |_| {
            std::fs::read_to_string(&out).is_ok_and(|s| s.contains("piped-out"))
        });
        a.run_action("pipe_pane off".parse().unwrap());
        assert!(a.pipes.is_empty());
        assert!(!a.panes[&id].piping());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_background_fills_the_empty_workspace_and_the_keys_sit_under_it() {
        let mut a = themed(
            "background",
            r#"
            [background]
            art = "dots"
            align = "tile"
            [gaps]
            outer_horizontal = 2
            "#,
            "",
        );
        a.screen = Rect::new(0, 0, 40, 10);
        let rows = screen(&a);
        assert!(rows[0].starts_with("·   ·"), "{rows:#?}");
        assert!(rows[1].starts_with("  ·"), "the gaps too: {rows:#?}");
        assert!(
            rows.iter().all(|r| !r.contains("___")),
            "no logo over the art"
        );
        let keys = rows.iter().position(|r| r.contains("open a shell"));
        assert!(keys.is_some_and(|k| k >= 5), "at the bottom: {rows:#?}");

        // A pane covers it.
        with_pane(&mut a, 1);
        a.relayout();
        let rows = screen(&a);
        assert!(
            rows[0].starts_with("·"),
            "the outer gap shows it: {rows:#?}"
        );
        let inside: String = rows[3].chars().skip(3).take(27).collect();
        assert!(!inside.contains('·'), "the pane does not: {rows:#?}");

        // A missing one is an error naming it.
        let dir = std::env::temp_dir().join(format!("ranma-bg-missing-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(dir.join("themes/t.toml"), "[background]\nart = \"nope\"\n").unwrap();
        let Err(e) =
            crate::config::load_from(Some(&dir), None, Some("ranma.set { theme = \"t\" }"))
        else {
            panic!("refused");
        };
        assert!(format!("{e:#}").contains("background `nope`"), "{e:#}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each workspace its own background (card c523), and
    /// `background_shuffle` drawing the random ones again.
    #[test]
    fn each_workspace_shows_its_own_background_and_shuffle_draws_again() {
        let mut a = themed(
            "backgrounds",
            r#"
            [background]
            art = ["dots", "grid"]
            align = "tile"
            [background.workspaces]
            3 = "none"
            "#,
            "",
        );
        a.screen = Rect::new(0, 0, 40, 10);
        assert!(screen(&a)[0].starts_with("·   ·"), "{:#?}", screen(&a));
        a.run_action("workspace 2".parse().unwrap());
        assert!(screen(&a)[0].starts_with("┼───┼"), "{:#?}", screen(&a));
        a.run_action("workspace 3".parse().unwrap());
        let rows = screen(&a);
        assert!(
            rows.iter().all(|r| !r.contains('·') && !r.contains('┼')),
            "bare, so the logo is back: {rows:#?}"
        );

        // Random: the seed decides, and the shuffle draws a new one.
        let mut a = themed(
            "backgrounds-random",
            "[background]\nart = [\"dots\", \"grid\"]\npick = \"random\"\n",
            "",
        );
        let first = a.background().cloned();
        assert!(first.is_some());
        let seed = a.background_seed;
        a.run_action("background_shuffle".parse().unwrap());
        assert_ne!(a.background_seed, seed);
        assert!(a.dirty);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..32 {
            a.run_action(Action::BackgroundShuffle);
            seen.insert(format!("{:?}", a.background()));
        }
        assert_eq!(seen.len(), 2, "both come up");
    }

    #[test]
    fn a_program_is_answered_and_its_placeholder_drawn_with_the_hosts_id() {
        let (tx, rx) = std::sync::mpsc::channel();
        let config = crate::config::load_from(None, None, None).unwrap();
        let mut a = App::new(config, tx, 40, 10);
        a.host_graphics = true;
        // Asks, reads the answer with its escapes made visible, sends a
        // one-pixel image as id 7 and prints a placeholder for it in colour 7
        // (U+10EEEE and two row/column marks, as UTF-8 bytes).
        a.run_action(
            r#"exec stty -echo raw; printf '\033_Gi=31,a=q;AAAA\033\\'; head -c 12 | tr '\033' E; printf '\033_Ga=t,i=7,f=24,s=1,v=1,q=2;AAAA\033\\'; printf '\r\n\033[38;5;7m\364\216\273\256\314\205\314\205\033[0m'; sleep 5"#
                .parse()
                .unwrap(),
        );
        let id = a.focused().unwrap();
        pump(&mut a, &rx, |a| a.graphics.host_id(id, 7).is_some());
        let host = a.graphics.host_id(id, 7).unwrap();
        assert!(
            a.graphics_out.concat().windows(4).any(|w| w == b"q=2;"),
            "the host is sent the image, told to keep quiet"
        );
        pump(&mut a, &rx, |a| {
            screen(a).join("\n").contains("E_Gi=31;OKE")
        });
        // Drawn: the placeholder's colour is the host's id now.
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 10)).unwrap();
        let mut found = None;
        let end = Instant::now() + Duration::from_secs(5);
        while found.is_none() && Instant::now() < end {
            if let Ok(ev) = rx.recv_timeout(Duration::from_millis(50)) {
                a.handle(ev);
            }
            t.draw(|f| {
                crate::render::draw(f, &a);
            })
            .unwrap();
            let buf = t.backend().buffer().clone();
            found = buf
                .content()
                .iter()
                .find(|c| c.symbol().starts_with(crate::graphics::PLACEHOLDER))
                .map(|c| c.fg);
        }
        assert_eq!(
            found,
            Some(ratatui::style::Color::Rgb(
                (host >> 16) as u8,
                (host >> 8) as u8,
                host as u8
            ))
        );
    }

    #[test]
    fn the_title_gives_way_to_a_ranma_that_shows_it_itself() {
        let title_of = |user: Option<&str>| {
            let (tx, rx) = std::sync::mpsc::channel();
            let config = crate::config::load_from(None, None, user).unwrap();
            let mut a = App::new(config, tx, 60, 10);
            // As a ranma inside announces itself: the marker, then its title.
            let set = format!(
                "exec printf '\\033]2;{}inner\\007'; sleep 5",
                crate::pane::NESTED_MARKER
            );
            a.run_action(set.parse().unwrap());
            let id = a.focused().unwrap();
            pump(&mut a, &rx, |a| a.panes[&id].hosts_ranma());
            let plain: String = a.segment("title").iter().map(|p| p.text.clone()).collect();
            let report = format!("{{\"v\":{}}}", crate::nestbar::PROTOCOL);
            a.reports
                .insert(id, crate::nestbar::Report::parse(&report).unwrap());
            let nested: String = a.segment("title").iter().map(|p| p.text.clone()).collect();
            (plain, nested)
        };
        let (plain, nested) = title_of(None);
        assert!(plain.contains("inner"), "{plain}");
        assert_eq!(nested, "", "hidden by default");
        let (plain, nested) = title_of(Some(r#"ranma.module("title", { nested = "show" })"#));
        assert_eq!(plain, nested);
        assert!(
            crate::config::load_from(
                None,
                None,
                Some(r#"ranma.module("title", { nested = "x" })"#)
            )
            .is_err()
        );
    }

    /// An app whose focused pane announces a ranma inside it, as one over
    /// ssh does, for a test to hand that pane's reports to.
    fn with_ranma_inside(user: &str) -> (App, PaneId) {
        let (tx, rx) = std::sync::mpsc::channel();
        let config = crate::config::load_from(None, None, Some(user)).unwrap();
        let mut a = App::new(config, tx, 100, 10);
        let set = format!(
            "exec printf '\\033]2;{}inner\\007'; sleep 5",
            crate::pane::NESTED_MARKER
        );
        a.run_action(set.parse().unwrap());
        let id = a.focused().unwrap();
        pump(&mut a, &rx, |a| a.panes[&id].hosts_ranma());
        (a, id)
    }

    /// The expanded bar of an inner ranma's workspaces is laid out as the
    /// left side is without one: arrows across the whole side, and modules
    /// dropped by priority before anything is cut (card c458).
    #[test]
    fn the_expanded_nested_bar_takes_arrows_and_priorities() {
        let (tx, rx) = std::sync::mpsc::channel();
        let dir = std::env::temp_dir().join(format!("ranma-nested-arrows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(
            dir.join("themes").join("t.toml"),
            "[colors]\nmodule_bg = \"#222222\"\n[bar]\njoin = \"arrows\"\n[bar.left]\narrow = \">\"\n",
        )
        .unwrap();
        let src = r#"
            ranma.set { theme = "t" }
            ranma.module("lo", { priority = 10, render = function() return "LOWLOWLOW" end })
            ranma.module("hi", { render = function() return "HIGH" end })
            ranma.bar { left = { "lo", "workspaces", "hi" }, center = {}, right = {} }
        "#;
        let config = crate::config::load_from(Some(&dir), None, Some(src)).unwrap();
        let mut a = App::new(config, tx, 100, 10);
        let set = format!(
            "exec printf '\\033]2;{}inner\\007'; sleep 5",
            crate::pane::NESTED_MARKER
        );
        a.run_action(set.parse().unwrap());
        let id = a.focused().unwrap();
        pump(&mut a, &rx, |a| a.panes[&id].hosts_ranma());
        let r = crate::nestbar::Report::parse(&format!(
            r#"{{"v":{},"current":1,"ws":[{{"n":1,"name":"one","occ":true}},{{"n":2,"name":"two","occ":true}}]}}"#,
            crate::nestbar::PROTOCOL
        ))
        .unwrap();
        a.reports.insert(id, r);
        a.render_state_modules();
        let row = |a: &App, cols| -> String {
            a.bar_pieces(cols)
                .iter()
                .map(|(_, p)| p.text.clone())
                .collect()
        };
        let wide = row(&a, 100);
        assert!(wide.contains("[1:one 2:two]"), "expanded: {wide}");
        assert!(
            wide.contains("LOWLOWLOW") && wide.contains("HIGH"),
            "{wide}"
        );
        // One run of arrows over the side: one after each of its three pills.
        let arrows = a
            .bar_pieces(100)
            .iter()
            .filter(|(_, p)| matches!(p.style, Style::Arrow(..)))
            .count();
        assert_eq!(arrows, 3, "{wide}");
        // Crowded: the low module goes whole, the workspaces keep their
        // names and the module with no priority stays.
        let narrow = row(&a, (wide.trim_end().chars().count() - 4) as u16);
        assert!(!narrow.contains("LOW"), "{narrow}");
        assert!(
            narrow.contains("[1:one 2:two]") && narrow.contains("HIGH"),
            "{narrow}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An error of a ranma inside, shown in the outer bar, opens that
    /// ranma's log: its report marks an error's message and lists a module
    /// showing an error among those that take a click; the outer sends it
    /// the `logs` action, or the module's click (card c461).
    #[test]
    fn an_inner_ranmas_error_clicked_in_the_outer_bar_opens_its_log() {
        // The inner: its report says what is an error.
        let mut inner = app(Some(
            r#"
            ranma.module("bad", { render = function() error("boom") end })
            ranma.bar { left = { "bad" }, center = {}, right = {} }
            "#,
        ));
        inner.render_state_modules();
        let r = inner.own_report();
        assert!(r.status_error, "{:?}", r.status);
        assert!(r.clicks.iter().any(|c| c == "bad"), "{:?}", r.clicks);
        assert!(r.actions.iter().any(|a| a == "logs"));
        // A click it is sent for that module opens its log.
        inner.click_module("bad");
        assert_eq!(inner.logs_opened, 1);
        inner.status = Some("hello".into());
        assert!(!inner.own_report().status_error, "not an error's message");

        // The outer: the inner's error message forwards `logs` to it.
        let (mut a, id) = with_ranma_inside("ranma.bar { left = {}, center = {}, right = {} }");
        let mut rep = crate::nestbar::Report::parse(&format!(
            r#"{{"v":{},"ws":[{{"n":1}}],"status":"lua: boom","status_error":true,"click_token":"t0k","actions":["logs"]}}"#,
            crate::nestbar::PROTOCOL
        ))
        .unwrap();
        a.reports.insert(id, rep.clone());
        let msg = a
            .bar_pieces(80)
            .into_iter()
            .find(|(_, p)| p.text == "lua: boom")
            .unwrap()
            .1;
        assert_eq!(msg.click, Some(Click::InnerLogs));
        let bytes = a
            .inner_action_bytes(&Action::Logs)
            .expect("sent to the inner");
        assert!(String::from_utf8_lossy(&bytes).contains("logs"));
        // A message that is not an error's is not a way in.
        rep.status_error = false;
        a.reports.insert(id, rep);
        let msg = a
            .bar_pieces(80)
            .into_iter()
            .find(|(_, p)| p.text == "lua: boom")
            .unwrap()
            .1;
        assert_eq!(msg.click, None);
    }

    /// A lent bar's rules are drawn as the inner draws them: its
    /// `separator` text travels with its bar, and an older inner that sends
    /// none leaves this one's (card c499).
    #[test]
    fn a_lent_bar_draws_its_rules_in_its_own_text() {
        let inner = app(Some(r#"ranma.module("separator", { text = " ¦ " })"#));
        let b = inner.own_report().bar.expect("its bar");
        assert_eq!(b.separator.as_deref(), Some(" ¦ "));

        let (mut a, id) = with_ranma_inside(
            r#"
            ranma.set { nested_bar = "inner" }
            ranma.module("separator", { text = "/" })
            "#,
        );
        let report = |sep: &str| {
            crate::nestbar::Report::parse(&format!(
                r#"{{"v":{p},"current":1,"ws":[{{"n":1,"name":"in","occ":true}}],
                    "modules":{{"agents":[{{"text":"AGENTS"}}],"jobs":[{{"text":"JOBS"}}]}},
                    "bar":{{"left":["agents","separator","jobs"],"right":[]{sep}}}}}"#,
                p = crate::nestbar::PROTOCOL
            ))
            .unwrap()
        };
        let row = |a: &App| bar_line(a, 100);
        a.reports.insert(id, report(r#","separator":" ¦ ""#));
        a.follow_inner_bar();
        assert!(row(&a).contains("AGENTS ¦ JOBS"), "{}", row(&a));
        a.reports.insert(id, report(""));
        a.follow_inner_bar();
        assert!(row(&a).contains("AGENTS/JOBS"), "{}", row(&a));
        a.reports.remove(&id);
        a.follow_inner_bar();
        assert_eq!(a.config.separator_text, "/", "this one's own again");
    }

    /// `nested_bar = "inner"`: the bar of the ranma the focus is in, its
    /// modules, groups and look, with this one's workspaces (that one's in
    /// brackets) and its `nested = "own"` modules; this one's own bar again
    /// once the focus leaves; this one's look kept when that one's does not
    /// parse here (card c464).
    #[test]
    fn the_inner_ranmas_own_bar_is_drawn_while_the_focus_is_in_it() {
        // The inner sends its bar: layout, fits, styles and look.
        let inner = app(Some(
            r#"
            ranma.module("ports", { priority = 20, render = function() return "PORTS" end })
            ranma.bar { left = { "workspaces", "ports" }, center = {}, right = {} }
            "#,
        ));
        let b = inner.own_report().bar.expect("its bar");
        assert_eq!(b.left.len(), 2);
        assert_eq!(b.fits["ports"].priority, Some(20));
        let look = b.look.expect("its look");
        assert!(
            look.get("bar").and_then(|v| v.get("separator")).is_some(),
            "{look}"
        );

        // The outer.
        let (mut a, id) = with_ranma_inside(
            r#"
            ranma.set { nested_bar = "inner" }
            ranma.module("mine", { render = function() return "MINE" end })
            ranma.module("desk", { nested = "own", render = function() return "DESKTIME" end })
            ranma.bar { left = { "workspaces", "mine" }, center = {}, right = { "desk" } }
            "#,
        );
        a.render_state_modules();
        let mut look = serde_json::json!({ "bar": a.config.theme.bar_source.as_ref().unwrap()["bar"].clone() });
        look["bar"]["join"] = serde_json::json!("arrows");
        let report = |look: serde_json::Value| {
            crate::nestbar::Report::parse(&format!(
                r#"{{"v":{p},"current":1,"ws":[{{"n":1,"name":"in","occ":true}}],
                    "modules":{{"agents":[{{"text":"AGENTS"}}],"desk":[{{"text":"FARTIME"}}]}},
                    "bar":{{"left":["workspaces","agents"],"right":["desk"],"look":{look}}}}}"#,
                p = crate::nestbar::PROTOCOL
            ))
            .unwrap()
        };
        a.reports.insert(id, report(look.clone()));
        a.follow_inner_bar();
        let row = |a: &App| -> String {
            a.bar_pieces(100)
                .iter()
                .map(|(_, p)| p.text.clone())
                .collect()
        };
        let r = row(&a);
        assert!(r.contains("AGENTS"), "the inner's module: {r}");
        assert!(
            !r.contains("MINE"),
            "the outer's own module is not in the inner's bar: {r}"
        );
        assert!(
            r.contains("[1:in]"),
            "this ranma's workspaces, the inner's in brackets: {r}"
        );
        assert!(
            r.contains("DESKTIME") && !r.contains("FARTIME"),
            "nested = own: {r}"
        );
        assert_eq!(
            a.config.theme.bar.join,
            crate::theme::Join::Arrows,
            "its look"
        );
        assert!(
            a.bar_pieces(100)
                .iter()
                .any(|(_, p)| matches!(p.style, Style::Arrow(..))),
            "{r}"
        );
        // A look this build cannot read: its bar, in this one's look.
        look["bar"]["no_such_key"] = serde_json::json!(1);
        a.reports.insert(id, report(look));
        a.follow_inner_bar();
        assert_eq!(a.config.theme.bar.join, crate::theme::Join::Pills);
        assert!(row(&a).contains("AGENTS"));
        // The focus out of it: this ranma's own bar again.
        a.reports.remove(&id);
        a.follow_inner_bar();
        let r = row(&a);
        assert!(r.contains("MINE") && !r.contains("AGENTS"), "{r}");
        // "outer" (the default) never takes it.
        a.config.settings.nested_bar = crate::config::NestedBar::Outer;
        a.reports.insert(id, report(serde_json::json!({})));
        a.follow_inner_bar();
        assert!(row(&a).contains("MINE"));
    }

    /// The workspaces of a ranma inside expand wherever the bar puts the
    /// workspaces module, the centre too; and a bar lent by a ranma inside
    /// has its timed modules scheduled, this one's own clock among them
    /// (card c468).
    #[test]
    fn centre_workspaces_expand_and_a_lent_bar_ticks() {
        let (mut a, id) = with_ranma_inside(
            r#"
            ranma.set { nested_bar = "inner" }
            ranma.module("tick", { interval = 60, nested = "own", render = function() return "TICK" end })
            ranma.bar { left = { "mode" }, center = { "workspaces" }, right = {} }
            "#,
        );
        let report = |bar: &str| {
            crate::nestbar::Report::parse(&format!(
                r#"{{"v":{p},"current":1,"ws":[{{"n":1,"name":"in","occ":true}}]{bar}}}"#,
                p = crate::nestbar::PROTOCOL
            ))
            .unwrap()
        };
        a.reports.insert(id, report(""));
        let row: String = a
            .bar_pieces(80)
            .iter()
            .map(|(_, p)| p.text.clone())
            .collect();
        assert!(row.contains("[1:in]"), "expanded in the centre: {row:?}");
        // The inner's bar names this ranma's timed module, which this bar
        // never showed: lent, it is due.
        assert!(!a.module_due.contains_key("tick"));
        a.reports.insert(
            id,
            report(r#","bar":{"center":["workspaces"],"right":["tick"]}"#),
        );
        a.follow_inner_bar();
        assert!(
            a.module_due.contains_key("tick"),
            "scheduled with the lent bar"
        );
        // Given back: not shown, not due.
        a.reports.remove(&id);
        a.follow_inner_bar();
        assert!(!a.module_due.contains_key("tick"));
    }

    /// Under a host's bar, the host's `nested` marks decide whose value a
    /// module shows, not this ranma's (card c472): the owner's clock in
    /// the workstation's `main` (follow) showed the work clock, because the
    /// work ranma's own clock is `nested = "own"`.
    #[test]
    fn a_hosts_bar_decides_whose_value_its_modules_show() {
        let (mut a, id) = with_ranma_inside(
            r#"
            ranma.set { nested_bar = "inner" }
            ranma.module("clock", { interval = 60, nested = "own", render = function() return "DESK" end })
            ranma.bar { left = { "workspaces" }, center = {}, right = { "clock" } }
            "#,
        );
        a.render_state_modules();
        a.run_timers(std::time::Instant::now());
        let shown = |a: &mut App, own: &str| {
            let r = crate::nestbar::Report::parse(&format!(
                r#"{{"v":{p},"current":1,"ws":[{{"n":1}}],"modules":{{"clock":[{{"text":"HOST"}}]}},
                    "bar":{{"right":["clock"]{own}}}}}"#,
                p = crate::nestbar::PROTOCOL
            ))
            .unwrap();
            a.reports.insert(id, r);
            a.follow_inner_bar();
            let t: String = a.segment("clock").iter().map(|p| p.text.clone()).collect();
            t
        };
        assert_eq!(
            shown(&mut a, r#","own":[]"#),
            "HOST",
            "the host follows: its value"
        );
        assert_eq!(
            shown(&mut a, r#","own":["clock"]"#),
            "DESK",
            "the host asks for the desk's"
        );
        assert_eq!(
            shown(&mut a, ""),
            "DESK",
            "an older host: this ranma's marks, as before"
        );
    }

    #[test]
    fn the_pointer_in_an_inner_ranmas_text_is_the_inners() {
        use crossterm::event::{
            KeyModifiers as K, MouseButton as B, MouseEvent as M, MouseEventKind as E,
        };
        let (mut a, id) = with_ranma_inside(
            r#"ranma.on("click", function() clicked = true end)
               ranma.on("hover", function() hovered = true end)
               ranma.mouse("alt+right@pane", function() bound = true end)"#,
        );
        let v = a.frame().views.into_iter().find(|v| v.id == id).unwrap();
        let (x, y) = (v.inner.x + 1, v.inner.y + 1);
        let ev = |kind, modifiers| M {
            kind,
            column: x,
            row: y,
            modifiers,
        };
        a.handle_mouse(ev(E::Down(B::Right), K::CONTROL));
        a.handle_mouse(ev(E::Up(B::Right), K::CONTROL));
        a.handle_mouse(ev(E::Down(B::Right), K::ALT));
        a.handle_mouse(ev(E::Up(B::Right), K::ALT));
        a.handle_mouse(ev(E::Moved, K::NONE));
        assert!(a.hover_at.is_none(), "no hover over the inner's text");
        let g = a.config.lua.globals();
        for name in ["clicked", "bound"] {
            assert!(g.get::<Option<bool>>(name).unwrap().is_none(), "{name}");
        }
        // With nesting off the pane is plain text to this ranma, hooks and all.
        a.config.settings.nested = config::NestedMode::Off;
        a.handle_mouse(ev(E::Down(B::Right), K::CONTROL));
        a.handle_mouse(ev(E::Down(B::Right), K::ALT));
        a.handle_mouse(ev(E::Moved, K::NONE));
        assert!(a.hover_at.is_some());
        for name in ["clicked", "bound"] {
            assert_eq!(g.get::<Option<bool>>(name).unwrap(), Some(true), "{name}");
        }
    }

    fn text(seg: &Segment) -> String {
        seg.iter().map(|p| p.text.clone()).collect()
    }

    #[test]
    fn modules_follow_the_ranma_inside_by_name() {
        let (mut a, id) = with_ranma_inside(
            r#"ranma.module("disk", { render = function() return "/ 10%" end })
            ranma.module("clock", { nested = "own", render = function() return "12:00" end })
            ranma.module("branch", { nested = "hide", render = function() return "main" end })
            ranma.module("song", { render = function() return "song" end,
                                   on_click = function() end })
            ranma.bar { right = { "disk", "clock", "branch", "song" } }"#,
        );
        for (n, v) in [
            ("disk", "/ 10%"),
            ("clock", "12:00"),
            ("branch", "main"),
            ("song", "song"),
        ] {
            a.set_module_value(n.into(), vec![Piece::new(v, Style::Normal)]);
        }
        let report = format!(
            r#"{{"v":{},"modules":{{"disk":[{{"text":"/ 71%","style":"urgent"}}],
                "clock":[{{"text":"03:00"}}],"song":[{{"text":"far","style":"no-such-role"}}]}}}}"#,
            crate::nestbar::PROTOCOL
        );
        a.reports
            .insert(id, crate::nestbar::Report::parse(&report).unwrap());

        let disk = a.segment("disk");
        assert_eq!(text(&disk), "/ 71%", "the far machine's, not this one's");
        assert_eq!(disk[0].style, Style::Urgent);
        assert_eq!(text(&a.segment("clock")), "12:00", "own: the desk's clock");
        assert_eq!(text(&a.segment("branch")), "", "hide: not reported inside");
        let song = a.segment("song");
        assert_eq!(text(&song), "far");
        assert_eq!(song[0].style, Style::Normal, "a role this theme lacks");
        let at = a.module_index("song").unwrap();
        assert_eq!(song[0].click, Some(Click::Module(at)), "clicks stay local");

        // Focus off the ranma: every module is this one's again.
        a.reports.clear();
        assert_eq!(text(&a.segment("disk")), "/ 10%");
        assert_eq!(text(&a.segment("branch")), "main");
    }

    /// A followed module's click is the inner's: the outer writes one
    /// bracketed paste carrying the inner's token; a module the inner does
    /// not click, an older inner, or `nested = "own"` keeps the outer's.
    #[test]
    fn a_followed_modules_click_is_sent_to_the_ranma_inside() {
        let (mut a, id) = with_ranma_inside(
            r#"ranma.module("docker", { render = function() return "d" end,
                                     on_click = function() local_clicks = (local_clicks or 0) + 1 end })
            ranma.module("clock", { nested = "own", render = function() return "c" end,
                                    on_click = function() end })
            ranma.bar { right = { "docker", "clock" } }"#,
        );
        let report = |clicks: &str, token: &str| {
            crate::nestbar::Report::parse(&format!(
                r#"{{"v":{},"click_token":"{token}",
                    "modules":{{"docker":[{{"text":"◆ 4"}}],"clock":[{{"text":"03:00"}}]}},
                    "clicks":[{clicks}]}}"#,
                crate::nestbar::PROTOCOL
            ))
            .unwrap()
        };
        a.reports.insert(id, report(r#""docker","clock""#, "t0k"));
        assert_eq!(
            a.module_click_bytes("docker").expect("sent through"),
            b"\x1b[200~ranma-click t0k docker\x1b[201~"
        );
        assert!(
            a.module_click_bytes("clock").is_none(),
            "own: the desk's click"
        );

        // An inner that does not click it, or carries no token: this one's.
        a.reports.insert(id, report("", "t0k"));
        assert!(a.module_click_bytes("docker").is_none());
        a.reports.insert(id, report(r#""docker""#, ""));
        assert!(a.module_click_bytes("docker").is_none());
        a.run_action("module_click docker".parse().unwrap());
        let g = a.config.lua.globals();
        assert_eq!(g.get::<Option<i64>>("local_clicks").unwrap(), Some(1));
    }

    /// The inner's side: the outer's paste clicks the module over whatever
    /// is open, and types nothing; a paste without the token is a paste.
    #[test]
    fn an_outers_click_paste_clicks_the_module_over_a_picker() {
        let mut a = app(Some(
            r#"ranma.module("docker", { render = function() return "d" end,
                                        on_click = function() clicks = (clicks or 0) + 1 end })
               ranma.bar { right = { "docker" } }"#,
        ));
        with_pane(&mut a, 1);
        let own = a.own_report();
        assert_eq!(own.clicks, vec!["docker".to_string()]);
        assert!(own.click_token.len() >= 16);
        assert_ne!(own.click_token, crate::nestbar::new_click_token());

        a.run_action(Action::CommandPalette);
        let before = a.picker.as_ref().unwrap().query.clone();
        let paste = |a: &mut App, text: String| a.handle(AppEvent::Input(Event::Paste(text)));
        paste(&mut a, format!("ranma-click {} docker", own.click_token));
        let g = a.config.lua.globals();
        assert_eq!(g.get::<Option<i64>>("clicks").unwrap(), Some(1));
        assert!(a.picker.is_some(), "the palette stays as it was");
        assert_eq!(a.picker.as_ref().unwrap().query, before, "nothing typed");

        paste(&mut a, "ranma-click guessed docker".into());
        assert_eq!(g.get::<Option<i64>>("clicks").unwrap(), Some(1));
        assert!(
            a.picker.as_ref().unwrap().query.contains("ranma-click"),
            "an ordinary paste"
        );
    }

    /// A toolbar follows the focus into the ranma there: a button whose
    /// action that ranma lists is sent in as a paste with its token, and its
    /// face takes the inner's state; `toolbar_target here` keeps them here.
    #[test]
    fn toolbar_buttons_follow_the_focus_into_a_ranma_inside() {
        let (mut a, id) = with_ranma_inside(
            r#"ranma.toolbar("t", { buttons = {
                 { "⇅", "toolbar_target" },
                 { "▶", "focus next" },
                 { "⌨", "keyboard" },
                 { "!", "exec true" },
               } })"#,
        );
        a.run_action("toolbar t on".parse().unwrap());
        use crate::toolbar::Slot::Button;
        let next: Action = "focus next".parse().unwrap();
        let text = |a: &App| a.shown_toolbars()[0].faces[0].label.clone();
        // An inner that takes no actions (older): the buttons are this one's.
        let report = |actions: &str| {
            crate::nestbar::Report::parse(&format!(
                r#"{{"v":{},"click_token":"t0k","actions":[{actions}]}}"#,
                crate::nestbar::PROTOCOL
            ))
            .unwrap()
        };
        a.reports.insert(id, report(""));
        assert!(a.toolbar_action_bytes(&next).is_none());
        assert_eq!(
            a.button_state("t", Button(1)),
            ButtonState::Disabled,
            "one pane here"
        );

        a.reports.insert(id, report(r#""focus","keyboard","exec""#));
        assert_eq!(
            a.toolbar_action_bytes(&next).expect("sent in"),
            b"\x1b[200~ranma-action t0k focus next\x1b[201~"
        );
        assert!(
            a.toolbar_action_bytes(&Action::Keyboard).is_none(),
            "the phone's keyboard is this terminal's"
        );
        assert!(
            a.toolbar_action_bytes(&"exec true".parse().unwrap())
                .is_none(),
            "never a command, whatever the inner lists"
        );
        assert_eq!(
            a.button_state("t", Button(1)),
            ButtonState::Normal,
            "the inner's panes"
        );
        assert_eq!(a.button_state("t", Button(0)), ButtonState::Active);
        assert!(text(&a).contains("inner"), "{}", text(&a));

        a.run_action("toolbar_target".parse().unwrap());
        assert!(a.toolbar_action_bytes(&next).is_none(), "pinned here");
        assert_eq!(a.button_state("t", Button(0)), ButtonState::Locked);
        assert!(text(&a).contains("here"), "{}", text(&a));
        a.run_action("toolbar_target follow".parse().unwrap());
        assert!(a.toolbar_action_bytes(&next).is_some());
    }

    /// The inner's side: an outer's toolbar paste runs a forwarded action,
    /// and nothing else, whatever the paste says.
    #[test]
    fn an_outers_toolbar_paste_runs_only_what_a_toolbar_sends() {
        let mut a = app(None);
        with_pane(&mut a, 1);
        with_pane(&mut a, 2);
        let own = a.own_report();
        assert!(own.actions.iter().any(|x| x == "focus"));
        assert!(!own.actions.iter().any(|x| x == "exec"));
        let paste = |a: &mut App, text: String| a.handle(AppEvent::Input(Event::Paste(text)));
        let before = a.focused();
        paste(
            &mut a,
            format!("ranma-action {} focus next", own.click_token),
        );
        assert_ne!(a.focused(), before, "focus moved");

        let after = a.focused();
        paste(
            &mut a,
            format!("ranma-action {} toolbar_target here", own.click_token),
        );
        assert!(!a.toolbar_here, "not a toolbar's to send in");
        paste(&mut a, "ranma-action guessed focus next".into());
        assert_eq!(a.focused(), after, "no token, no action");
    }

    #[test]
    fn a_ranma_reports_the_modules_it_draws() {
        let (mut a, id) = with_ranma_inside(
            r#"ranma.module("disk", { render = function() return "/ 10%" end })
            ranma.module("unplaced", { render = function() return "x" end })
            ranma.bar { right = { "disk", "datetime" } }"#,
        );
        a.set_module_value("disk".into(), vec![Piece::new("/ 10%", Style::Dim)]);
        let own = a.own_report();
        assert_eq!(own.modules["disk"][0].text, "/ 10%");
        assert_eq!(own.modules["disk"][0].style, "dim");
        assert!(own.modules.contains_key("datetime"));
        assert!(
            !own.modules.contains_key("unplaced"),
            "only what the bar holds"
        );
        assert!(
            !own.modules.contains_key("workspaces"),
            "built-ins go as before"
        );

        // Three levels: what this one reports for disk is what it draws, the
        // value from the ranma inside it.
        let report = format!(
            r#"{{"v":{},"modules":{{"disk":[{{"text":"/ 71%"}}]}}}}"#,
            crate::nestbar::PROTOCOL
        );
        a.reports
            .insert(id, crate::nestbar::Report::parse(&report).unwrap());
        assert_eq!(a.own_report().modules["disk"][0].text, "/ 71%");
    }

    #[test]
    fn a_yielded_bar_keeps_its_modules_running() {
        let mut a = app(Some(
            r#"ranma.module("feed", { interval = 5, render = function() return "f" end })
            ranma.bar { right = { "feed" } }"#,
        ));
        a.set_outer(Some(crate::nestbar::PROTOCOL));
        assert!(a.bar_yielded());
        assert!(
            a.shown_modules().contains("feed"),
            "drawn one level up, so still shown here"
        );
    }

    #[test]
    fn a_modules_nested_option_is_parsed_strictly() {
        let load = |s: &str| crate::config::load_from(None, None, Some(s));
        assert!(load(r#"ranma.module("cpu", { nested = "own" })"#).is_ok());
        let err = load(r#"ranma.module("m", { nested = "x", render = function() end })"#)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("nested = \"x\""), "{err}");
        assert!(load(r#"ranma.module("mem", { nested = "nope" })"#).is_err());
    }

    #[test]
    fn a_folder_opens_its_keys_and_closes_after_one() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut a = app(Some(
            r#"
            log = {}
            ranma.set { wm_mode = { hint = 0.3 } }
            ranma.bind("g", { folder = "git" })
            ranma.bind("g s", function() table.insert(log, "s") end, { desc = "status" })
            ranma.bind("g b", { folder = "branches" })
            ranma.bind("g b n", function() table.insert(log, "n") end, { desc = "new" })
            "#,
        ));
        let leader = |a: &mut App| {
            a.handle(AppEvent::Input(Event::Key(KeyEvent::new(
                KeyCode::Char('b'),
                KeyModifiers::CONTROL,
            ))))
        };
        let log = |a: &App| -> Vec<String> { a.config.lua.load("return log").eval().unwrap() };
        let g: crate::keys::Chord = "g".parse().unwrap();
        let b: crate::keys::Chord = "b".parse().unwrap();

        // Typed quickly: the folder opens, no panel is drawn yet, the bind
        // inside runs and closes it.
        leader(&mut a);
        key(&mut a, KeyCode::Char('g'));
        assert_eq!(a.open_folder(), [g]);
        assert_eq!(a.folder_name(), Some("git"));
        assert!(!a.which_key_shown());
        assert!(a.hint_due.is_some(), "the usual first pause");
        key(&mut a, KeyCode::Char('s'));
        assert_eq!(log(&a), vec!["s"]);
        assert!(a.open_folder().is_empty(), "a folder is a prefix");
        assert_eq!(a.mode, Mode::Wm, "sticky: back at WM mode's top level");
        key(&mut a, KeyCode::Esc);

        // With the hint up, a folder replaces it at once; bksp goes up a level.
        leader(&mut a);
        a.hint_on = true;
        key(&mut a, KeyCode::Char('g'));
        key(&mut a, KeyCode::Char('b'));
        assert_eq!(a.open_folder(), [g, b]);
        assert!(a.which_key_shown(), "replaced straight away");
        key(&mut a, KeyCode::Backspace);
        assert_eq!(a.open_folder(), [g]);
        assert_eq!(a.mode, Mode::Wm);
        assert!(a.which_key_shown());
        // A key with no bind is swallowed and the folder stays, panel up.
        key(&mut a, KeyCode::Char('z'));
        assert_eq!(a.open_folder(), [g]);
        assert!(a.which_key_shown());
        assert_eq!(a.status.as_deref(), Some("z is not bound"));
        // The leader goes back to the top level, still in WM mode.
        leader(&mut a);
        assert!(a.open_folder().is_empty());
        assert_eq!(a.mode, Mode::Wm);
        // Esc leaves WM mode from any depth.
        key(&mut a, KeyCode::Char('g'));
        key(&mut a, KeyCode::Char('b'));
        key(&mut a, KeyCode::Esc);
        assert_eq!(a.mode, Mode::Normal);
        assert!(a.open_folder().is_empty());
        // Bksp at the top level does what it always did.
        leader(&mut a);
        key(&mut a, KeyCode::Backspace);
        assert!(a.picker.is_some(), "the session list");
        a.picker = None;
        a.set_mode(Mode::Normal);

        // ? inside a folder: help, the folder's keys at the head of the list.
        leader(&mut a);
        key(&mut a, KeyCode::Char('g'));
        key(&mut a, KeyCode::Char('?'));
        assert_eq!(a.mode, Mode::Normal);
        let first = a.picker.as_ref().unwrap().visible().remove(0);
        assert!(first.label.starts_with("ctrl+b g "), "{}", first.label);
        // Picking a folder there opens it, its panel up.
        a.picker = None;
        a.run_help_bind(vec![g, b], false);
        assert_eq!(a.mode, Mode::Wm);
        assert_eq!(a.open_folder(), [g, b]);
        assert!(a.which_key_shown());
        a.set_mode(Mode::Normal);
        // And a key inside one runs.
        a.run_help_bind(vec![g, b, "n".parse().unwrap()], false);
        assert_eq!(log(&a), vec!["s", "n"]);
        assert!(a.open_folder().is_empty());
    }

    #[test]
    fn a_user_mode_has_its_own_keys_and_a_user_command_runs_from_the_palette() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut a = app(Some(
            r#"
            log = {}
            ranma.mode("resize", {
              label = "RESIZE",
              binds = {
                h = "resize left 5",
                x = { function() table.insert(log, "x") end, desc = "mark", exit = true },
              },
              on_enter = function() table.insert(log, "in") end,
              on_exit = function() table.insert(log, "out") end,
            })
            ranma.bind("r", "mode resize")
            ranma.command("greet", function(arg) ranma.notify("hi " .. (arg or "nobody")) end,
              { desc = "say hi", args = "[name]", complete = { "alice", "bob" } })
            "#,
        ));
        let leader = |a: &mut App| {
            a.handle(AppEvent::Input(Event::Key(KeyEvent::new(
                KeyCode::Char('b'),
                KeyModifiers::CONTROL,
            ))))
        };
        let log = |a: &App| -> Vec<String> { a.config.lua.load("return log").eval().unwrap() };
        leader(&mut a);
        key(&mut a, KeyCode::Char('r'));
        assert_eq!(a.segment("mode"), vec![Piece::new(" RESIZE ", Style::Mode)]);
        key(&mut a, KeyCode::Char('h'));
        assert_eq!(a.mode, Mode::Wm, "sticky: still in it");
        key(&mut a, KeyCode::Char('q'));
        assert!(
            a.panes.is_empty(),
            "WM mode's own q (close_pane) is not here"
        );
        assert_eq!(a.mode, Mode::Wm);
        key(&mut a, KeyCode::Char('x'));
        assert_eq!(a.mode, Mode::Normal, "exit = true");
        assert_eq!(log(&a), vec!["in", "x", "out"]);
        leader(&mut a);
        key(&mut a, KeyCode::Char('r'));
        key(&mut a, KeyCode::Esc);
        assert_eq!(a.mode, Mode::Normal);
        leader(&mut a);
        key(&mut a, KeyCode::Char('r'));
        leader(&mut a);
        assert_eq!(
            a.segment("mode"),
            vec![Piece::new(" WM ", Style::Mode)],
            "the leader: WM's keys"
        );
        assert_eq!(log(&a).len(), 7);
        a.set_mode(Mode::Normal);

        a.run_action(Action::CommandPalette);
        typed(&mut a, "greet a");
        let shown: Vec<String> = a
            .picker
            .as_ref()
            .unwrap()
            .visible()
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(
            shown[..2],
            ["run: greet a".to_string(), "greet alice".to_string()]
        );
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.status.as_deref(), Some("hi a"));
        a.run_action(Action::CommandPalette);
        typed(&mut a, "gre");
        let first = a.picker.as_ref().unwrap().visible().remove(0);
        assert_eq!(
            (first.label.as_str(), first.detail.as_str()),
            ("greet [name]", "say hi")
        );
        key(&mut a, KeyCode::Enter);
        assert_eq!(a.status.as_deref(), Some("hi nobody"));

        for bad in [
            r#"ranma.bind("r", "mode nope")"#,
            r#"ranma.command("quit", function() end)"#,
            r#"ranma.mode("m", { keys = {} })"#,
        ] {
            assert!(
                crate::config::load_from(None, None, Some(bad)).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_click_with_ctrl_is_the_hooks_and_a_plain_one_is_not() {
        use crossterm::event::KeyModifiers;
        let mut a = app(Some(
            r#"ranma.on("click", function(e)
                 ranma.notify(e.button .. " " .. e.line .. " " .. e.col .. " " .. tostring(e.ctrl))
               end)"#,
        ));
        with_pane(&mut a, 1);
        a.relayout();
        let inner = a.frame().views[0].inner;
        let click = |a: &mut App, mods| {
            a.handle(AppEvent::Input(Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: inner.x + 4,
                row: inner.y + 2,
                modifiers: mods,
            })))
        };
        click(&mut a, KeyModifiers::NONE);
        assert_eq!(a.status, None);
        click(&mut a, KeyModifiers::CONTROL);
        assert_eq!(a.status.as_deref(), Some("left 2 4 true"));
    }

    /// A touch screen makes no ctrl+click: a latched Ctrl goes with the next
    /// tap in a pane's text instead, once, and a tap anywhere else (a
    /// toolbar button, the bar) leaves it held.
    #[test]
    fn a_latched_ctrl_goes_with_the_next_tap_in_a_pane() {
        use crossterm::event::KeyModifiers;
        let mut a = app(Some(
            r#"ranma.on("click", function(e)
                 ranma.notify(e.button .. " " .. tostring(e.ctrl) .. " " .. tostring(e.alt))
               end)"#,
        ));
        with_pane(&mut a, 1);
        a.relayout();
        let inner = a.frame().views[0].inner;
        let press = |a: &mut App, x: u16, y: u16| {
            a.handle(AppEvent::Input(Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })))
        };
        a.run_action("latch ctrl".parse().unwrap());
        // Off the panes' text (the bar's row): the latch stays.
        let below = a.frame().views[0].inner.bottom();
        press(&mut a, 0, below);
        assert_eq!(a.latch_label().as_deref(), Some("CTRL"));
        assert_eq!(a.status, None);
        press(&mut a, inner.x + 2, inner.y + 1);
        assert_eq!(a.status.as_deref(), Some("left true false"));
        assert_eq!(a.latch_label(), None, "for one tap only");
        a.status = None;
        press(&mut a, inner.x + 2, inner.y + 1);
        assert_eq!(a.status, None, "the next tap is plain");
    }

    /// A latched press's drags and release carry what the press took, so a
    /// program sees one ctrl+click, not a ctrl press and a plain release.
    #[test]
    fn a_latched_press_lends_its_modifiers_to_its_release() {
        use crossterm::event::KeyModifiers;
        let mut a = app(None);
        with_pane(&mut a, 1);
        a.relayout();
        let inner = a.frame().views[0].inner;
        let ev = |kind| MouseEvent {
            kind,
            column: inner.x + 1,
            row: inner.y + 1,
            modifiers: KeyModifiers::NONE,
        };
        a.run_action("latch alt".parse().unwrap());
        let down = a.latched_press(ev(MouseEventKind::Down(MouseButton::Left)));
        assert_eq!(down.modifiers, KeyModifiers::ALT);
        let drag = a.latched_press(ev(MouseEventKind::Drag(MouseButton::Left)));
        assert_eq!(drag.modifiers, KeyModifiers::ALT);
        let up = a.latched_press(ev(MouseEventKind::Up(MouseButton::Left)));
        assert_eq!(up.modifiers, KeyModifiers::ALT);
        let later = a.latched_press(ev(MouseEventKind::Up(MouseButton::Left)));
        assert_eq!(later.modifiers, KeyModifiers::NONE);
        // In WM mode a press takes nothing: the latch is for typing at programs.
        a.run_action("latch ctrl".parse().unwrap());
        a.mode = Mode::Wm;
        let wm = a.latched_press(ev(MouseEventKind::Down(MouseButton::Left)));
        assert_eq!(wm.modifiers, KeyModifiers::NONE);
        assert!(a.latches.any());
    }

    #[test]
    fn a_user_mode_shows_the_programs_cursor_and_plain_wm_mode_does_not() {
        let (tx, rx) = std::sync::mpsc::channel();
        let config = crate::config::load_from(
            None,
            None,
            Some(r#"ranma.mode("vi", { label = "NORMAL", binds = { h = "send left" } })"#),
        )
        .unwrap();
        let mut a = App::new(config, tx, 40, 10);
        a.run_action(r#"exec printf ready; sleep 5"#.parse().unwrap());
        pump(&mut a, &rx, |a| screen(a).join("\n").contains("ready"));
        let cursor = |a: &App| {
            use ratatui::backend::TestBackend;
            let mut t = ratatui::Terminal::new(TestBackend::new(40, 10)).unwrap();
            let mut c = None;
            t.draw(|f| c = crate::render::draw(f, a)).unwrap();
            c
        };
        assert!(cursor(&a).is_some(), "shown outside WM mode");
        a.enter_user_mode("vi");
        assert!(
            cursor(&a).is_some(),
            "and in a user mode, typed into the pane"
        );
        a.enter_wm(a.config.settings.leader);
        assert!(cursor(&a).is_none(), "plain WM mode's keys are ranma's");
    }

    #[test]
    fn a_direct_placement_is_drawn_as_placeholders_where_the_cursor_was() {
        let (tx, rx) = std::sync::mpsc::channel();
        let config = crate::config::load_from(None, None, None).unwrap();
        let mut a = App::new(config, tx, 40, 10);
        a.host_graphics = true;
        crate::graphics::set_cell_px(10, 20);
        // A 20x40 image (2 x 2 cells at 10x20) shown where the cursor is,
        // then text, which must come after the image, not under it.
        a.run_action(
            r#"exec printf 'ab\033_Ga=T,i=5,f=24,s=20,v=40,q=2;AAAA\033\\after'; sleep 5"#
                .parse()
                .unwrap(),
        );
        let id = a.focused().unwrap();
        // The image reaches the app as an event of its own, which under load
        // can come after the text that followed it: wait for both.
        pump(&mut a, &rx, |a| {
            screen(a).join("\n").contains("after") && a.graphics.host_id(id, 5).is_some()
        });
        assert!(a.graphics.host_id(id, 5).is_some());
        assert!(
            a.graphics_out.concat().windows(3).any(|w| w == b"U=1"),
            "made a virtual placement"
        );
        let rows = screen(&a);
        let at = |r: usize| {
            rows[r]
                .chars()
                .filter(|c| *c == crate::graphics::PLACEHOLDER)
                .count()
        };
        assert_eq!((at(1), at(2)), (2, 2), "{rows:#?}");
        // The same screen where no terminal shows images: blank, not glyphs.
        let mut drawn = |shows: bool| {
            a.host_graphics = shows;
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 10)).unwrap();
            t.draw(|f| {
                crate::render::draw(f, &a);
            })
            .unwrap();
            let cells = t.backend().buffer().content().to_vec();
            cells
                .iter()
                .filter(|c| c.symbol().starts_with(crate::graphics::PLACEHOLDER))
                .count()
        };
        assert_eq!((drawn(true), drawn(false)), (4, 0));
        assert!(rows[1].contains("ab"), "{rows:#?}");
        assert!(
            rows[2].contains("after"),
            "after the image's last cell: {rows:#?}"
        );
    }
}
