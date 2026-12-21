//! Loading `init.lua`: the built-in defaults first, then the user's file on top.
//!
//! The Lua state outlives loading. Binds and hooks can be Lua functions, and those
//! live in the state's registry, so [`Config`] owns the `Lua` that created them.
//! That also means Lua only ever runs on events, never per frame: the renderer reads
//! the plain Rust fields below and never calls into Lua.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result};
use mlua::{Function, Lua, LuaSerdeExt, RegistryKey, Table, Value};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::action::Action;
use crate::keys::Chord;
use crate::theme::{self, Theme};

pub const DEFAULT_INIT_LUA: &str = include_str!("../assets/init.lua");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Dwindle,
    Manual,
    /// One master pane on the left, the rest stacked on the right.
    Master,
    /// One tiled pane on screen at a time, the others as tabs above it: the
    /// whole workspace drawn as a tabbed group. The tree is kept as it is, so
    /// another layout gives the tiling back.
    Monocle,
    /// niri's: a strip of columns wider than the screen, the view scrolling
    /// to the focused one (`crate::strip`).
    Scrolling,
    /// A policy written in Lua (`ranma.placement`, see `crate::placement`).
    Lua(crate::placement::PolicyId),
}

// By name, as the setting spells it: the built-ins as they always were, so
// snapshots and handovers written before policies existed still read.
impl Serialize for Layout {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for Layout {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Layout::from_name(&s).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown layout `{s}` (dwindle, manual, master, monocle, scrolling, or a ranma.placement declared before it is named)"
            ))
        })
    }
}

impl Layout {
    /// Every layout, in the order the setting and the picker list them.
    pub const ALL: [Layout; 5] = [
        Layout::Dwindle,
        Layout::Manual,
        Layout::Master,
        Layout::Monocle,
        Layout::Scrolling,
    ];

    /// The name the setting takes (`layout = "dwindle"`).
    pub fn name(self) -> &'static str {
        match self {
            Layout::Dwindle => "dwindle",
            Layout::Manual => "manual",
            Layout::Master => "master",
            Layout::Monocle => "monocle",
            Layout::Scrolling => "scrolling",
            Layout::Lua(id) => crate::placement::name(id),
        }
    }

    /// A built-in, or a policy some `ranma.placement` declared.
    pub fn from_name(s: &str) -> Option<Layout> {
        Layout::ALL
            .into_iter()
            .find(|l| l.name() == s)
            .or_else(|| crate::placement::find(s).map(Layout::Lua))
    }
}

/// Which plugin manager comes along (DESIGN.md, "hako ships with ranma").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginManager {
    /// hako, cloned on the first start and loaded on `require("hako")`.
    Hako,
    /// No manager: plugins come from `pack/*/start/`, `ranma.packadd`, or
    /// a manager of the user's own.
    None,
}

/// What the mouse does outside WM mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseMode {
    /// Clicking a pane focuses it; clicks and wheel go on to programs that ask.
    Click,
    /// Focus follows the pointer.
    Hover,
    /// The mouse belongs to the host terminal (its selection, its scrolling);
    /// ranma only sees it in WM mode.
    Off,
}

/// Whether ranma steps aside for a ranma running in the focused pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NestedMode {
    /// Announce ourselves in the host's title, and pass every key to a ranma
    /// found in the focused pane.
    Auto,
    Off,
}

/// Which workspaces the workspaces module expands into the workspaces of the
/// ranma in their focused pane (see `nestbar`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NestedWorkspaces {
    /// Only the one on your path: the current workspace's.
    #[default]
    Focused,
    All,
    /// None: every workspace as it always was.
    Off,
}

/// Where the which-key hint stands (`wm_mode.hint_at`): on the bar beside
/// the mode chip, or in a corner or the centre of the space the panes use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HintAt {
    #[default]
    Bar,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
}

impl HintAt {
    pub const NAMES: [&str; 6] = [
        "bar",
        "top_left",
        "top_right",
        "bottom_left",
        "bottom_right",
        "center",
    ];

    pub fn parse(name: &str) -> Option<HintAt> {
        let all = [
            HintAt::Bar,
            HintAt::TopLeft,
            HintAt::TopRight,
            HintAt::BottomLeft,
            HintAt::BottomRight,
            HintAt::Center,
        ];
        Self::NAMES.iter().position(|n| *n == name).map(|i| all[i])
    }
}

/// Whose colours this ranma draws with when it runs inside another ranma
/// (DESIGN.md, "An inner ranma in the outer's colours").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeColors {
    /// Its own theme's, always.
    Own,
    /// The `[colors]` of the ranma around it, sent when the terminal
    /// attached; its own theme's anywhere else.
    Outer,
    /// The `[colors]` of the innermost ranma on the focus path, from its
    /// report, while the focused pane holds one; its own theme's otherwise.
    Inner,
}

/// When ranma's title names the host it runs on (`⧉ ranma@vps · nvim`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TitleHost {
    /// When the terminal showing this ranma reached it over SSH.
    Ssh,
    Always,
    Never,
}

/// Whether a server keeps a snapshot of itself and offers it after a reboot
/// (DESIGN.md, "Layouts").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RestoreMode {
    /// Write snapshots; a fresh server asks whether to bring the last back.
    Ask,
    /// Neither write nor ask.
    Off,
}

/// Whether a pane stays when its program ends (tmux's `remain-on-exit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemainOnExit {
    /// The pane closes with its program, as it always did.
    Off,
    /// It stays when the program failed: a non-zero status, or a signal.
    Failed,
    /// It always stays.
    On,
}

impl RemainOnExit {
    /// Whether a program that ended with this status leaves its pane.
    pub fn keeps(self, code: Option<i32>) -> bool {
        match self {
            RemainOnExit::Off => false,
            RemainOnExit::Failed => code != Some(0),
            RemainOnExit::On => true,
        }
    }
}

/// What ranma does when its source has moved on (see `update`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateMode {
    /// A toast and a bar marker; `leader U` installs.
    Remind,
    /// Ask y/n, as oh-my-zsh does.
    Prompt,
    /// Never check.
    Off,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub leader: Chord,
    pub theme: String,
    pub plugin_manager: PluginManager,
    pub layout: Layout,
    /// With `layout = "master"`: the master's share of the width, for a new
    /// master area (a resized one keeps its size).
    pub master_ratio: f32,
    /// With `layout = "scrolling"`: the widths `column_width next` steps
    /// through, a new column's width, the narrowest column, and when the
    /// view centres the focused column.
    pub scroll_widths: Vec<crate::strip::Width>,
    pub scroll_width: crate::strip::Width,
    pub scroll_min: u16,
    pub scroll_center: crate::strip::Center,
    pub preserve_split: bool,
    pub shell: Option<String>,
    pub scrollback_lines: usize,
    /// What ends a word for copy mode's word motions and a double click
    /// (alacritty's semantic escape characters; card c427).
    pub word_separators: String,
    /// `profile`: the profile in use when a server (or a standalone ranma)
    /// starts. Not on a reload or an upgrade, which keep the one in use
    /// (card c470).
    pub start_profile: Option<String>,
    /// A second press on the same cell within this is a double one (c432).
    pub mouse_double_click: std::time::Duration,
    /// How long the pointer rests on a rail before it opens, how long after
    /// it left the open bar closes, and the rest before a rail's tooltip.
    pub bar_open_delay: std::time::Duration,
    pub bar_close_delay: std::time::Duration,
    pub bar_tooltip_delay: std::time::Duration,
    /// Copies kept as paste buffers (card c431).
    pub buffers_kept: usize,
    /// Lines one notch of the wheel scrolls (card c429).
    pub mouse_wheel_lines: u8,
    /// What the `logs` action opens the log in.
    pub logs_open: LogsOpen,
    /// Whose bar is drawn while the focus is in a ranma inside this one:
    /// this one's, or that ranma's own (card c464).
    pub nested_bar: NestedBar,
    /// Where toasts stack, and how long one lasts unless it says (c430).
    pub toast_position: crate::toast::Corner,
    pub toast_timeout: std::time::Duration,
    /// The pointer on a toast stops their time (c509).
    pub toast_pause_on_hover: bool,
    /// The letters hint labels are made of, easiest first (card c428).
    pub hint_alphabet: String,
    /// Hints label URLs in the text (OSC 8 links always).
    pub hint_urls: bool,
    pub wm_mode_sticky: bool,
    /// How long WM mode waits before showing the which-key hint; `None` is off.
    pub wm_mode_hint: Option<std::time::Duration>,
    pub wm_mode_hint_at: HintAt,
    pub mouse: MouseMode,
    pub updates: UpdateMode,
    pub update_check_hours: f64,
    pub nested: NestedMode,
    /// Reaches this ranma even while it passes keys to one inside it; pressed
    /// again in WM mode, it goes one level down.
    pub outer_leader: Chord,
    pub title_host: TitleHost,
    pub theme_colors: ThemeColors,
    pub restore: RestoreMode,
    /// A paste that is nothing but paths of local files, into a pane running
    /// ssh, is uploaded first.
    pub paste_upload: bool,
    /// Writes the clipboard's image as PNG to stdout; `None` is the platform's.
    pub paste_image_command: Option<String>,
    /// The extensions `ranma.open_here` opens at another machine's asking
    /// (`fetch::known_kind` ones only).
    pub open_here_kinds: Vec<String>,
    /// Under WSL, copies also go straight to Windows' clipboard (`winclip`).
    pub windows_clipboard: bool,
    /// Outside WSL, with the terminal on this machine, copies also go straight
    /// to its clipboard (`sysclip`).
    pub system_clipboard: bool,
    /// An empty workspace shows the logo and how to start (Enter, help).
    pub splash: bool,
    /// How long a pane that printed must stay quiet for `pane_idle`.
    pub pane_idle: std::time::Duration,
    /// Mark a workspace in the bar when a pane in it prints while it is not
    /// shown (tmux's `monitor-activity`).
    pub monitor_activity: bool,
    /// How long a pane watched with `monitor_silence` must stay quiet after
    /// printing before it says so.
    pub monitor_silence: std::time::Duration,
    pub remain_on_exit: RemainOnExit,
}

impl Default for Settings {
    // Only a starting point for the builder: assets/init.lua sets every field, and
    // that file, not this impl, is the documented default.
    fn default() -> Self {
        Settings {
            leader: "ctrl+b".parse().unwrap(),
            theme: theme::DEFAULT_THEME_NAME.into(),
            plugin_manager: PluginManager::Hako,
            layout: Layout::Dwindle,
            master_ratio: 0.55,
            scroll_widths: crate::strip::DEFAULT_WIDTHS.to_vec(),
            scroll_width: crate::strip::Width::Frac(1, 2),
            scroll_min: 40,
            scroll_center: crate::strip::Center::Never,
            preserve_split: true,
            shell: None,
            scrollback_lines: 10_000,
            word_separators: alacritty_terminal::term::SEMANTIC_ESCAPE_CHARS.to_string(),
            hint_alphabet: "asdfghjklqwertyuiopzxcvbnm".to_string(),
            mouse_wheel_lines: 3,
            start_profile: None,
            logs_open: LogsOpen::Pager,
            nested_bar: NestedBar::Outer,
            buffers_kept: crate::app::buffers_kept_default(),
            mouse_double_click: std::time::Duration::from_millis(400),
            bar_open_delay: std::time::Duration::from_millis(300),
            bar_close_delay: std::time::Duration::from_millis(400),
            bar_tooltip_delay: std::time::Duration::from_millis(150),
            toast_position: crate::toast::Corner::TopRight,
            toast_timeout: crate::toast::DEFAULT_TIMEOUT,
            toast_pause_on_hover: true,
            hint_urls: true,
            wm_mode_sticky: true,
            wm_mode_hint: Some(std::time::Duration::from_millis(500)),
            wm_mode_hint_at: HintAt::Bar,
            mouse: MouseMode::Click,
            updates: UpdateMode::Remind,
            update_check_hours: 24.0,
            nested: NestedMode::Auto,
            outer_leader: "ctrl+alt+b".parse().unwrap(),
            title_host: TitleHost::Ssh,
            theme_colors: ThemeColors::Own,
            restore: RestoreMode::Ask,
            paste_upload: true,
            paste_image_command: None,
            open_here_kinds: crate::fetch::DEFAULT_KINDS
                .iter()
                .map(|k| k.to_string())
                .collect(),
            windows_clipboard: true,
            system_clipboard: true,
            splash: true,
            pane_idle: std::time::Duration::from_secs(5),
            monitor_activity: false,
            monitor_silence: std::time::Duration::from_secs(10),
            remain_on_exit: RemainOnExit::Off,
        }
    }
}

/// One `ranma.set { ... }` call. Every field is optional because each call only
/// changes what it names; unknown fields are errors so typos surface at load.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsPatch {
    leader: Option<String>,
    profile: Option<String>,
    theme: Option<String>,
    plugin_manager: Option<PluginManager>,
    layout: Option<Layout>,
    master_ratio: Option<f32>,
    scroll_widths: Option<Vec<crate::strip::WidthSetting>>,
    scroll_width: Option<crate::strip::WidthSetting>,
    scroll_min: Option<u16>,
    scroll_center: Option<crate::strip::Center>,
    preserve_split: Option<bool>,
    shell: Option<String>,
    scrollback_lines: Option<usize>,
    word_separators: Option<String>,
    hint_alphabet: Option<String>,
    mouse_wheel_lines: Option<u8>,
    logs_open: Option<LogsOpen>,
    nested_bar: Option<NestedBar>,
    buffers_kept: Option<usize>,
    mouse_double_click: Option<u64>,
    bar_open_delay: Option<u64>,
    bar_close_delay: Option<u64>,
    bar_tooltip_delay: Option<u64>,
    hint_urls: Option<bool>,
    wm_mode: Option<WmModePatch>,
    mouse: Option<MouseMode>,
    updates: Option<UpdateMode>,
    update_check_hours: Option<f64>,
    nested: Option<NestedMode>,
    outer_leader: Option<String>,
    title_host: Option<TitleHost>,
    theme_colors: Option<ThemeColors>,
    restore: Option<RestoreMode>,
    paste: Option<PastePatch>,
    open_here_kinds: Option<Vec<String>>,
    toasts: Option<ToastsPatch>,
    windows_clipboard: Option<bool>,
    system_clipboard: Option<bool>,
    splash: Option<bool>,
    pane_idle: Option<f64>,
    monitor_activity: Option<bool>,
    monitor_silence: Option<f64>,
    remain_on_exit: Option<RemainOnExit>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToastsPatch {
    position: Option<crate::toast::Corner>,
    timeout: Option<f64>,
    pause_on_hover: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PastePatch {
    upload: Option<bool>,
    image_command: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WmModePatch {
    sticky: Option<bool>,
    /// Seconds before the hint shows, or false for none.
    hint: Option<HintSetting>,
    hint_at: Option<HintAt>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum HintSetting {
    On(bool),
    After(f64),
}

#[derive(Debug, Clone)]
pub enum BindAction {
    Builtin(Action),
    /// Shared, so the builder can be copied before a plugin runs and the
    /// copy put back if the plugin fails.
    Lua(Rc<RegistryKey>),
    /// A key with keys behind it (`{ folder = NAME }`): pressing it opens
    /// them in WM mode, and the which-key hint shows them instead of the
    /// top level.
    Folder(Folder),
}

/// A folder's name and its keys, which may be folders in turn.
#[derive(Debug, Clone)]
pub struct Folder {
    pub name: String,
    pub binds: HashMap<Chord, Bind>,
}

#[derive(Debug, Clone)]
pub struct Bind {
    pub action: BindAction,
    /// Whether WM mode ends after this bind fires.
    pub exits_mode: bool,
    /// `{ exit = ... }` as written: when given, it decides alone, over
    /// `wm_mode.sticky` too (a resize that stays in WM mode while every other
    /// bind is one-shot).
    pub exit: Option<bool>,
    /// The action as written, for `--check-config` and error messages.
    pub label: String,
    /// A short name for the which-key hint (`{ desc = "..." }`); a Lua bind
    /// has no action to name it by otherwise.
    pub desc: Option<String>,
    /// The which-key heading it is listed under (`{ group = "..." }`).
    pub group: Option<String>,
}

impl Bind {
    /// The folder this key opens, when it is one.
    pub fn folder(&self) -> Option<&Folder> {
        match &self.action {
            BindAction::Folder(f) => Some(f),
            _ => None,
        }
    }
}

/// The keys behind `path` (chords after the leader, each but the last a
/// folder): the folder the path ends at, or `None` when it does not lead to
/// one. An empty path is `top` itself.
pub fn folder_binds<'a>(
    top: &'a HashMap<Chord, Bind>,
    path: &[Chord],
) -> Option<&'a HashMap<Chord, Bind>> {
    let mut table = top;
    for c in path {
        table = &table.get(c)?.folder()?.binds;
    }
    Some(table)
}

/// A mode of the user's (`ranma.mode`): WM mode with a key table of its own,
/// entered with the `mode` action.
#[derive(Clone)]
pub struct UserMode {
    /// What the bar's mode module says while it is on (` RESIZE `).
    pub label: String,
    pub binds: HashMap<Chord, Bind>,
    /// Stay in it after a bind fires (unless the bind says `exit`); Esc and
    /// Enter leave.
    pub sticky: bool,
    /// Its own which-key pause: `None` follows `wm_mode.hint`, `Some(None)`
    /// never shows the hint in this mode.
    pub hint: Option<Option<std::time::Duration>>,
    /// Where its which-key hint stands; `None` follows `wm_mode.hint_at`.
    pub hint_at: Option<HintAt>,
    /// The focused pane's cursor shape while it is on; `None` keeps the
    /// program's.
    pub cursor: Option<alacritty_terminal::vte::ansi::CursorShape>,
    /// Which keys it leaves unbound go on to the program instead of being
    /// swallowed.
    pub pass: ModePass,
    pub on_enter: Option<Rc<RegistryKey>>,
    pub on_exit: Option<Rc<RegistryKey>>,
}

/// What a user mode does with a key it does not bind (`ranma.mode`'s `pass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModePass {
    /// Swallowed, as in WM mode.
    #[default]
    None,
    /// A key with Ctrl, Alt or Super, or one that types no character
    /// (arrows, Tab, Backspace, F-keys) goes to the program; a plain or
    /// shifted character is still swallowed. A layer over a program's own
    /// keys (vi.ranma's NORMAL), where alt+f and ctrl+r stay the program's
    /// but a stray letter must not type.
    Modified,
    /// Every key it does not bind goes to the program.
    All,
}

impl ModePass {
    pub fn lets(self, chord: Chord) -> bool {
        use crate::keys::Key;
        match self {
            ModePass::None => false,
            ModePass::All => true,
            ModePass::Modified => {
                chord.mods.ctrl
                    || chord.mods.alt
                    || chord.mods.super_
                    || !matches!(chord.key, Key::Char(_) | Key::Space)
            }
        }
    }
}

/// A command of the user's (`ranma.command`), run from the palette.
#[derive(Clone)]
pub struct UserCommand {
    pub func: Rc<RegistryKey>,
    pub desc: Option<String>,
    /// What it takes, as the palette shows it (`<name>`, `[n]`).
    pub args: Option<String>,
    /// Its argument's values: a list, or a function returning one.
    pub complete: Option<Rc<RegistryKey>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Event {
    PaneOpen,
    PaneClose,
    FocusChange,
    WorkspaceChange,
    SessionSwitch,
    ModeChange,
    ConfigReload,
    /// A shell said a command finished (OSC 133; see `osc`).
    CommandFinished,
    /// A terminal started driving the screen (DESIGN.md, "Several terminals on
    /// one server"): its size, and whether it is a phone.
    DriverChange,
    /// A shell said a command started (OSC 133 C).
    CommandStarted,
    /// A pane's shell moved to another directory (OSC 7, or seen in /proc
    /// when a command finished).
    CwdChange,
    /// A pane's program set a different title.
    TitleChange,
    /// A pane rang the bell.
    Bell,
    /// A pane that was printing has printed nothing for `pane_idle` seconds.
    PaneIdle,
    /// The settings panel changed an option's value (live, saved or not).
    OptionChange,
    /// The pointer came to rest on another cell of a pane.
    Hover,
    /// A click with Ctrl or Alt held in a pane's text: the hook's, not the
    /// program's.
    Click,
    /// ranma put text on the clipboard (copy mode, a drag, hints, a
    /// program's OSC 52, ranma.copy).
    Copy,
    /// The window of the terminal driving the screen gained or lost the
    /// desktop's focus.
    ClientFocus,
    /// A bar module came on screen (placed in the bar, with a bar showing).
    ModuleShown,
    /// A bar module went off screen.
    ModuleHidden,
    /// A workspace was given a layout of its own, or the setting back
    /// (`workspace_layout`).
    LayoutChange,
    /// A pane's terminal changed size, once the size settled.
    PaneResize,
    /// A pane floated or was tiled again.
    FloatChange,
    /// A workspace was named, renamed or had its name cleared.
    WorkspaceRename,
    /// The close key, the pane menu or a toolbar is about to close a pane: a
    /// hook returning false keeps it.
    BeforeClose,
    /// A pane's program went onto the alternate screen (a full-screen
    /// program started) or back to the main one.
    ScreenChange,
    /// Another profile came into use, or none (`use_profile`, the `profile`
    /// action, or a reload that no longer defines the one in use).
    ProfileChange,
}

/// Every event by the name `ranma.on` takes.
pub const EVENTS: [(&str, Event); 28] = [
    ("pane_open", Event::PaneOpen),
    ("pane_close", Event::PaneClose),
    ("focus_change", Event::FocusChange),
    ("workspace_change", Event::WorkspaceChange),
    ("session_switch", Event::SessionSwitch),
    ("mode_change", Event::ModeChange),
    ("config_reload", Event::ConfigReload),
    ("command_finished", Event::CommandFinished),
    ("driver_change", Event::DriverChange),
    ("command_started", Event::CommandStarted),
    ("cwd_change", Event::CwdChange),
    ("title_change", Event::TitleChange),
    ("bell", Event::Bell),
    ("pane_idle", Event::PaneIdle),
    ("hover", Event::Hover),
    ("option_change", Event::OptionChange),
    ("click", Event::Click),
    ("copy", Event::Copy),
    ("client_focus", Event::ClientFocus),
    ("layout_change", Event::LayoutChange),
    ("pane_resize", Event::PaneResize),
    ("float_change", Event::FloatChange),
    ("workspace_rename", Event::WorkspaceRename),
    ("before_close", Event::BeforeClose),
    ("screen_change", Event::ScreenChange),
    ("module_shown", Event::ModuleShown),
    ("module_hidden", Event::ModuleHidden),
    ("profile_change", Event::ProfileChange),
];

impl Event {
    pub fn name(self) -> &'static str {
        EVENTS
            .iter()
            .find(|(_, e)| *e == self)
            .map(|(n, _)| *n)
            .expect("every event is in EVENTS")
    }
}

impl FromStr for Event {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = crate::renames::name(crate::renames::Kind::Event, s, "ranma.on")?;
        EVENTS
            .iter()
            .find(|(n, _)| *n == s)
            .map(|(_, e)| *e)
            .ok_or_else(|| format!("unknown event `{s}`"))
    }
}

/// Modules ranma draws itself. Anything else in a bar list must be defined with
/// `ranma.module`.
pub const BUILTIN_MODULES: [&str; 9] = [
    "message",
    "mode",
    "session",
    "workspaces",
    "title",
    "panes",
    "pane_strip",
    "update",
    crate::bar::RULE,
];

/// Built-in modules that read the machine on a timer (see `sysstat`), with
/// their default interval in seconds. Named in the bar, they are defined with
/// these defaults; `ranma.module` changes only `interval` and `format`.
pub const SYSTEM_MODULES: [(&str, f64); 2] = [("cpu", 2.0), ("mem", 5.0)];

/// Which modules the bar shows, in order, on each side: a module, or a
/// group of modules in one pill (`{ "cpu", "mem", style = "sys" }`, card
/// c445), the same entries a titlebar's sides hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BarLayout {
    pub left: Vec<TitleEntry>,
    pub center: Vec<TitleEntry>,
    pub right: Vec<TitleEntry>,
    /// `large`: three rows, chips on the middle one (DESIGN.md, "A mobile view").
    pub size: crate::toolbar::Size,
    /// Cells the centre keeps before the sides are shared out.
    pub center_min: u16,
}

impl BarLayout {
    /// Every module named, groups' members in place.
    pub fn all(&self) -> impl Iterator<Item = &String> {
        self.left
            .iter()
            .chain(&self.center)
            .chain(&self.right)
            .flat_map(TitleEntry::names)
    }
}

/// The names in a side, groups' members in place.
pub fn names(side: &[TitleEntry]) -> Vec<String> {
    side.iter().flat_map(TitleEntry::names).cloned().collect()
}

/// A side of plain names, as a test or a built-in default writes it.
pub fn modules<S: AsRef<str>>(names: &[S]) -> Vec<TitleEntry> {
    names
        .iter()
        .map(|n| TitleEntry::Piece(n.as_ref().to_string()))
        .collect()
}

#[derive(Debug, Clone)]
pub enum ModuleKind {
    /// A Lua function returning a string or `{ text = ..., style = ... }`;
    /// with `fields`, a table of those fields, shown through a format the
    /// user may replace (card c515).
    Lua {
        render: Rc<RegistryKey>,
        fields: Option<ModuleFields>,
    },
    /// A shell command; its first line of output is the text.
    Exec {
        command: String,
        /// `%s` is replaced by the output line.
        format: Option<String>,
        /// How long a run may take before it is killed (card c434).
        timeout: std::time::Duration,
    },
    /// CPU usage since the last tick, from /proc/stat. `%s` is `12%`.
    Cpu { format: Option<String> },
    /// Memory in use, from /proc/meminfo. `%s` is `24.1G`.
    Mem { format: Option<String> },
}

/// A module's named values and the format that shows them: a plugin's
/// default, or the user's `ranma.module(name, { format = ... })`.
#[derive(Debug, Clone)]
pub struct ModuleFields {
    pub names: Vec<String>,
    pub format: theme::Format,
}

impl ModuleFields {
    /// `fmt` read as this module's format: every placeholder one of its
    /// fields.
    fn format(&self, who: &str, fmt: &str) -> Result<theme::Format, String> {
        let f = theme::Format::parse(fmt).map_err(|e| format!("{who}: format {e}"))?;
        let names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        f.check(&format!("{who}: format"), &names)?;
        Ok(f)
    }
}

impl ModuleKind {
    fn system(name: &str, format: Option<String>) -> Option<ModuleKind> {
        match name {
            "cpu" => Some(ModuleKind::Cpu { format }),
            "mem" => Some(ModuleKind::Mem { format }),
            _ => None,
        }
    }
}

fn system_module(
    name: &str,
    interval: Option<f64>,
    format: Option<String>,
    nested: ModuleNested,
) -> Option<ModuleDef> {
    let default = SYSTEM_MODULES.iter().find(|(n, _)| *n == name)?.1;
    Some(ModuleDef {
        on_click: None,
        interval: Some(std::time::Duration::from_secs_f64(
            interval.unwrap_or(default),
        )),
        kind: ModuleKind::system(name, format)?,
        nested,
    })
}

#[derive(Debug, Clone)]
pub struct ModuleDef {
    /// How often to refresh. `None` for a Lua module means "when ranma's state
    /// changes" (focus, workspace, title, mode) instead of on a timer.
    pub interval: Option<std::time::Duration>,
    pub kind: ModuleKind,
    /// A function a click on the module calls (a plugin's own module).
    pub on_click: Option<Rc<RegistryKey>>,
    /// Whose value it shows while the focus is in a ranma inside this one.
    pub nested: ModuleNested,
}

/// What a module draws while the focused pane runs a ranma that reports its
/// own modules (DESIGN.md, "The bar's modules follow the nested path").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModuleNested {
    /// The innermost ranma's module of the same name, when one reports it;
    /// this one's own otherwise.
    #[default]
    Follow,
    /// Always this ranma's own: a fact about the desk, like its clock.
    Own,
    /// As `Follow`, but blank when no ranma inside reports it: a fact about
    /// the focused pane that is wrong about a pane running ssh.
    Hide,
}

impl ModuleNested {
    fn parse(name: &str, opts: &Table) -> mlua::Result<ModuleNested> {
        match opts.get::<Option<String>>("nested")?.as_deref() {
            None | Some("follow") => Ok(ModuleNested::Follow),
            Some("own") => Ok(ModuleNested::Own),
            Some("hide") => Ok(ModuleNested::Hide),
            Some(other) => Err(rt_err(format!(
                "ranma.module(\"{name}\"): nested = \"{other}\" (expected \"follow\", \"own\" or \"hide\")"
            ))),
        }
    }
}

/// What a pane's title row may show without a `ranma.title_piece`
/// (DESIGN.md, "Title bars a theme can build").
pub const BUILTIN_PIECES: [&str; 6] = ["title", "sync", "badges", "index", "tabs", "icon"];
/// A title piece naming one owner's badge: `badge:ports`.
pub const BADGE_PIECE: &str = "badge:";
/// The owner of the badges `ranma.rule` sets, declared by ranma itself.
pub const RULES_BADGE_OWNER: &str = "rules";

/// `ranma.titlebar`: the pieces a pane's title row shows, in order, on each
/// side. Unset, the row is the theme's `title_format` at `title_align`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TitleLayout {
    pub left: Vec<TitleEntry>,
    pub center: Vec<TitleEntry>,
    pub right: Vec<TitleEntry>,
}

impl TitleLayout {
    /// Every piece named, groups' members in place.
    pub fn all(&self) -> impl Iterator<Item = &String> {
        self.left
            .iter()
            .chain(&self.center)
            .chain(&self.right)
            .flat_map(TitleEntry::names)
    }
}

/// Whose bar this ranma draws while the focus is in a ranma inside it
/// (DESIGN.md, "A host's own bar, over ssh"): `outer`, its own, with that
/// ranma's module values by name; `inner`, that ranma's (its modules,
/// groups, priorities and look), keeping this one's workspaces, mode and
/// position, and its `nested = "own"` modules' values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NestedBar {
    Outer,
    Inner,
}

/// What the `logs` action opens ranma's log in: `less` at its end, or the
/// editor (`$VISUAL`, else `$EDITOR`, else `vi`) on its last line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LogsOpen {
    Pager,
    Editor,
}

/// A width on the bar: cells, or a share of the bar's (`"40%"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarWidth {
    Cells(u16),
    Percent(u8),
}

impl BarWidth {
    /// In cells, on a bar `cols` wide.
    pub fn cells(self, cols: u16) -> usize {
        match self {
            BarWidth::Cells(n) => n as usize,
            BarWidth::Percent(p) => cols as usize * p as usize / 100,
        }
    }

    /// Cells, when it does not depend on the bar's width.
    fn fixed(self) -> Option<u16> {
        match self {
            BarWidth::Cells(n) => Some(n),
            BarWidth::Percent(_) => None,
        }
    }

    fn parse(who: &str, key: &str, v: &Value) -> mlua::Result<Self> {
        let bad = || {
            rt_err(format!(
                "{who}: {key} is a number of cells (1-500) or a share of the bar (\"1%\"-\"100%\")"
            ))
        };
        match v {
            Value::Integer(n) if (1..=500).contains(n) => Ok(BarWidth::Cells(*n as u16)),
            Value::String(s) => {
                let s = s.to_str()?;
                let p: u8 = s
                    .strip_suffix('%')
                    .and_then(|n| n.trim().parse().ok())
                    .filter(|p| (1..=100).contains(p))
                    .ok_or_else(bad)?;
                Ok(BarWidth::Percent(p))
            }
            _ => Err(bad()),
        }
    }
}

/// How a module fits a bar too narrow for everything (card c447):
/// `priority`, how long it stays whole (the lowest goes first; unset, it is
/// never dropped, only cut), and the width its own text is held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModuleFit {
    pub priority: Option<u8>,
    pub min_width: Option<BarWidth>,
    pub max_width: Option<BarWidth>,
}

impl ModuleFit {
    fn parse(who: &str, opts: &Table) -> mlua::Result<Self> {
        let get = |k: &str| opts.get::<Value>(k);
        let width = |k: &str| -> mlua::Result<Option<BarWidth>> {
            match get(k)? {
                Value::Nil => Ok(None),
                v => BarWidth::parse(who, k, &v).map(Some),
            }
        };
        Ok(ModuleFit {
            priority: match get("priority")? {
                Value::Nil => None,
                v => Some(priority_of(&format!("{who}:"), &v)?),
            },
            min_width: width("min_width")?,
            max_width: width("max_width")?,
        })
    }
}

/// What a module is on a rail (card c525): each key as it was last given.
#[derive(Debug, Clone, Default)]
pub struct ModuleRail {
    pub icon: Option<String>,
    pub form: Option<RailForm>,
    /// Its value rows, a line each; what it may name depends on the module.
    pub format: Option<RailFormat>,
    /// Returns `{ title, lines, keys }` for its tooltip.
    pub tooltip: Option<Rc<RegistryKey>>,
    /// What a click does, for the tooltip.
    pub click_hint: Option<String>,
}

#[derive(Debug, Clone)]
pub enum RailForm {
    /// Its head over its value.
    Stack,
    Value,
    /// Its head alone, the value in the tooltip.
    Icon,
    Hide,
    /// A function of the width and the bar text, returning the rows.
    Draw(Rc<RegistryKey>),
}

#[derive(Debug, Clone)]
pub enum RailFormat {
    /// As given: read once the module it is for is known.
    Given(String),
    Fields(theme::Format),
    /// With `%s` for the value.
    Line(String),
}

/// The keys of `ranma.module` that say what it is on a rail.
const RAIL_KEYS: [&str; 5] = ["icon", "rail", "rail_format", "tooltip", "click_hint"];

impl ModuleRail {
    /// Take the keys `opts` gives; the others stay as they were.
    fn take(&mut self, lua: &Lua, who: &str, opts: &Table) -> mlua::Result<()> {
        use unicode_width::UnicodeWidthStr;
        let wrong = |k: &str, want: &str, v: &Value| {
            Err(rt_err(format!(
                "{who}: {k} must be {want}, not {}",
                match v {
                    Value::String(s) => format!("\"{}\"", s.to_string_lossy()),
                    v => v.type_name().to_string(),
                }
            )))
        };
        match opts.get::<Value>("icon")? {
            Value::Nil => {}
            Value::String(s) if (1..=2).contains(&s.to_string_lossy().width()) => {
                self.icon = Some(s.to_string_lossy());
            }
            v => return wrong("icon", "a glyph of one or two cells", &v),
        }
        const FORMS: &str = "\"stack\", \"value\", \"icon\", \"hide\" or a function";
        match opts.get::<Value>("rail")? {
            Value::Nil => {}
            Value::Function(f) => {
                self.form = Some(RailForm::Draw(Rc::new(lua.create_registry_value(f)?)));
            }
            v => {
                self.form = Some(
                    match v.as_string().map(|s| s.to_string_lossy()).as_deref() {
                        Some("stack") => RailForm::Stack,
                        Some("value") => RailForm::Value,
                        Some("icon") => RailForm::Icon,
                        Some("hide") => RailForm::Hide,
                        _ => return wrong("rail", FORMS, &v),
                    },
                );
            }
        }
        match opts.get::<Value>("rail_format")? {
            Value::Nil => {}
            Value::String(s) => self.format = Some(RailFormat::Given(s.to_string_lossy())),
            v => return wrong("rail_format", "a format", &v),
        }
        match opts.get::<Value>("tooltip")? {
            Value::Nil => {}
            Value::Function(f) => {
                self.tooltip = Some(Rc::new(lua.create_registry_value(f)?));
            }
            v => return wrong("tooltip", "a function", &v),
        }
        match opts.get::<Value>("click_hint")? {
            Value::Nil => {}
            Value::String(s) => self.click_hint = Some(s.to_string_lossy()),
            v => return wrong("click_hint", "text", &v),
        }
        Ok(())
    }
}

/// A `priority`, 0-100.
fn priority_of(who: &str, v: &Value) -> mlua::Result<u8> {
    match v {
        Value::Integer(n) if (0..=100).contains(n) => Ok(*n as u8),
        _ => Err(rt_err(format!("{who} priority is a number 0-100"))),
    }
}

/// One entry of a titlebar side: a piece, or a group of pieces that stand
/// in one pill (`{ "float", "zoom", "close", style = "buttons" }`), on the
/// ground and between the caps of the role it names (DESIGN.md, F6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleEntry {
    Piece(String),
    Group {
        pieces: Vec<String>,
        style: Option<String>,
        /// On the bar: how long the group stays as the bar narrows (card
        /// c447). A titlebar's groups narrow piece by piece and take none.
        priority: Option<u8>,
    },
}

impl TitleEntry {
    pub fn names(&self) -> std::slice::Iter<'_, String> {
        match self {
            TitleEntry::Piece(n) => std::slice::from_ref(n).iter(),
            TitleEntry::Group { pieces, .. } => pieces.iter(),
        }
    }
}

impl<'de> Deserialize<'de> for TitleEntry {
    /// A name, a list of names, or a group as `normalize_titlebar` leaves
    /// it (`{ pieces = {...}, style = "..." }`).
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Group {
            pieces: Vec<String>,
            style: Option<String>,
            priority: Option<u8>,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Name(String),
            List(Vec<String>),
            Group(Group),
        }
        let shape = "a piece's name, or a group { \"a\", \"b\", style = \"role\" } of names";
        Ok(
            match Raw::deserialize(d).map_err(|_| D::Error::custom(shape))? {
                Raw::Name(n) => TitleEntry::Piece(n),
                Raw::List(pieces) => TitleEntry::Group {
                    pieces,
                    style: None,
                    priority: None,
                },
                Raw::Group(g) => TitleEntry::Group {
                    pieces: g.pieces,
                    style: g.style,
                    priority: g.priority,
                },
            },
        )
    }
}

/// `ranma.bar`'s error, saying where a theme's key given to it belongs:
/// `join`, `separator` and the rest are how the bar looks, the theme's
/// `[bar]`, while `ranma.bar` says what it holds.
fn bar_error(who: &str, e: &str) -> String {
    let theirs = e
        .split_once("unknown field `")
        .and_then(|(_, rest)| rest.split_once('`'))
        .map(|(k, _)| k)
        .filter(|k| crate::theme::is_bar_key(k));
    match theirs {
        Some(k) => format!(
            "{who}: `{k}` is the theme's, not ranma.bar's: `{k} = ...` under [bar] in the theme \
             (or a profile's theme = {{ bar = {{ {k} = ... }} }}); ranma.bar takes left, center, right, size, center_min"
        ),
        None => format!("{who}: {e}"),
    }
}

/// A titlebar's groups, rewritten so serde can read them: Lua's `{ "a",
/// "b", style = "x" }` is a list with a key on the side, which reaches
/// serde as the list alone. Checked here, strictly, as it is rewritten.
fn normalize_titlebar(lua: &Lua, who: &str, value: &Value) -> mlua::Result<()> {
    normalize_entries(lua, who, value, false)
}

/// [`normalize_titlebar`] for the bar, whose groups also take a `priority`
/// (card c447).
fn normalize_bar(lua: &Lua, who: &str, value: &Value) -> mlua::Result<()> {
    normalize_entries(lua, who, value, true)
}

fn normalize_entries(lua: &Lua, who: &str, value: &Value, bar: bool) -> mlua::Result<()> {
    let Value::Table(t) = value else {
        return Ok(());
    };
    for side in ["left", "center", "right"] {
        let Ok(Value::Table(entries)) = t.get::<Value>(side) else {
            continue;
        };
        for pair in entries.clone().pairs::<Value, Value>() {
            let (k, v) = pair?;
            let Value::Table(e) = v else { continue };
            let mut pieces = Vec::new();
            let mut style = None;
            let mut priority = None;
            for item in e.pairs::<Value, Value>() {
                match item? {
                    (Value::Integer(_), Value::String(n)) => pieces.push(n.to_str()?.to_string()),
                    (Value::String(s), Value::String(v)) if s.to_str()? == "style" => {
                        style = Some(v.to_str()?.to_string());
                    }
                    (Value::String(s), v) if bar && s.to_str()? == "priority" => {
                        priority = Some(priority_of(&format!("{who}: {side}: a group's"), &v)?);
                    }
                    (Value::String(s), _) => {
                        return Err(rt_err(format!(
                            "{who}: {side}: a group takes names{}, not `{}`",
                            if bar {
                                ", `style` and `priority`"
                            } else {
                                " and `style`"
                            },
                            s.to_str()?
                        )));
                    }
                    (_, other) => {
                        return Err(rt_err(format!(
                            "{who}: {side}: a group holds piece names, not a {}",
                            other.type_name()
                        )));
                    }
                }
            }
            if pieces.is_empty() {
                return Err(rt_err(format!(
                    "{who}: {side}: a group needs a piece at least"
                )));
            }
            let g = lua.create_table()?;
            g.set("pieces", lua.create_sequence_from(pieces)?)?;
            if let Some(st) = style {
                g.set("style", st)?;
            }
            if let Some(p) = priority {
                g.set("priority", p)?;
            }
            entries.set(k, g)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TitlebarPatch {
    left: Option<Vec<TitleEntry>>,
    center: Option<Vec<TitleEntry>>,
    right: Option<Vec<TitleEntry>>,
}

fn apply_titlebar(t: &mut Option<TitleLayout>, patch: TitlebarPatch) {
    let t = t.get_or_insert_with(TitleLayout::default);
    if let Some(v) = patch.left {
        t.left = v;
    }
    if let Some(v) = patch.center {
        t.center = v;
    }
    if let Some(v) = patch.right {
        t.right = v;
    }
}

/// `ranma.title_piece(name, def)`: a piece of the title row, drawn for each
/// pane on screen. Run as a state-driven module is, never in a frame.
#[derive(Debug, Clone)]
pub struct TitlePieceDef {
    /// `render(pane)`: a string, `{ text, style }`, or nil (hidden there).
    pub render: Option<Rc<RegistryKey>>,
    /// A fixed text, for a piece with no `render` (a button's glyph).
    pub text: Option<String>,
    /// A role: one of the four or one the theme declares.
    pub style: Option<String>,
    /// The role while the pointer is over it.
    pub hover_style: Option<String>,
    /// What a plain left press on it does: it is a button.
    pub click: Option<BindAction>,
    pub interval: Option<std::time::Duration>,
    /// How long it stays as the pane narrows; higher stays longer.
    pub priority: Option<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BarPatch {
    left: Option<Vec<TitleEntry>>,
    center: Option<Vec<TitleEntry>>,
    right: Option<Vec<TitleEntry>>,
    size: Option<crate::toolbar::Size>,
    center_min: Option<u16>,
}

/// `ranma.profile(name, def)`: overrides applied over the base configuration
/// while the profile is in use (DESIGN.md, "A mobile view"). An overlay, never
/// an edit of the base, so going back is exact.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    set: SettingsPatch,
    #[serde(default)]
    bar: BarPatch,
    /// The title row's pieces while it is in use, over the base's: a look
    /// that needs both halves (a theme and its pieces) is shipped as one.
    #[serde(default)]
    titlebar: Option<TitlebarPatch>,
    /// The toolbars shown while it is in use, instead of the base's.
    #[serde(default)]
    toolbars: Option<Vec<String>>,
    /// Theme keys over the theme in use while it is (`bar.position`,
    /// `border.style`, `gaps`): the frame, which `set` cannot reach since the
    /// theme is read at load. Read strictly at load too, into `built`.
    #[serde(default)]
    theme: Option<toml::Table>,
    #[serde(skip)]
    built: Option<Theme>,
    /// What was declared, after the shorthands are normalized: what
    /// `ranma.profiles()` hands a plugin, so it can show what a profile
    /// changes without ranma growing a second reader of every field.
    #[serde(skip)]
    declared: serde_json::Value,
    /// The file and line whose code called `ranma.profile`: a plugin that
    /// writes profiles as files (profiles.ranma) tells its own from the
    /// rest by this, and a later declaration of the same name wins.
    #[serde(skip)]
    source: Option<(String, u32)>,
    /// `setup = function() ... end`: run after init.lua (and settings.toml)
    /// in a load made for this profile, so a switch to or from it is a
    /// reload (DESIGN.md, "A profile's setup is one more layer").
    #[serde(skip)]
    setup: Option<Rc<RegistryKey>>,
    /// What its setup's `ranma.set`s set, in the load made for it: with its
    /// `set` and `theme`, what the settings panel says the profile sets.
    #[serde(skip)]
    setup_set: toml::Table,
}

/// One declared profile, as `ranma.profiles()` answers: made once per load,
/// since profiles cannot change until the next one.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileEntry {
    pub name: String,
    pub source: Option<String>,
    pub line: Option<u32>,
    pub declared: serde_json::Value,
    /// It has a `setup`, so switching to or from it reloads the config.
    pub reloads: bool,
}

impl Profile {
    /// What it sets, for the settings panel: its `set` as declared, its
    /// setup's `ranma.set`s over that, and its `theme` keys, the file it
    /// is built over (`theme.base`) as the `theme` setting.
    fn layer(&self, name: &str) -> crate::options::ProfileLayer {
        let mut set = match self.declared.get("set").map(toml::Value::try_from) {
            Some(Ok(toml::Value::Table(t))) => t,
            _ => toml::Table::new(),
        };
        crate::options::merge(&mut set, self.setup_set.clone());
        let mut theme = self.theme.clone().unwrap_or_default();
        if let Some(base) = theme.remove("base") {
            set.insert("theme".into(), base);
        }
        crate::options::ProfileLayer {
            name: name.to_string(),
            set,
            theme,
        }
    }

    fn pieces(&self) -> impl Iterator<Item = &String> {
        self.titlebar
            .iter()
            .flat_map(|t| [&t.left, &t.center, &t.right])
            .flatten()
            .flatten()
            .flat_map(TitleEntry::names)
    }

    fn modules(&self) -> impl Iterator<Item = &String> {
        [&self.bar.left, &self.bar.center, &self.bar.right]
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(TitleEntry::names)
    }
}

/// `ranma.toolbar(name, def)`: a row of buttons (DESIGN.md, "A mobile view").
#[derive(Debug, Clone)]
pub struct ToolbarDef {
    pub position: crate::toolbar::Position,
    pub size: crate::toolbar::Size,
    pub buttons: Vec<Button>,
}

#[derive(Debug, Clone)]
pub struct Button {
    pub label: crate::toolbar::Label,
    pub action: BindAction,
}

impl Button {
    /// The action a button runs, when it is one ranma knows (not Lua).
    pub fn builtin(&self) -> Option<&Action> {
        match &self.action {
            BindAction::Builtin(a) => Some(a),
            BindAction::Lua(_) | BindAction::Folder(_) => None,
        }
    }
}

/// `ranma.hint_pattern(regex, { action })`: more for hints to label
/// (card c428): paths, hashes, a board's card ids.
#[derive(Debug, Clone)]
pub struct HintPattern {
    pub regex: regex::Regex,
    pub action: HintAction,
}

/// What picking a pattern's hint does; capitals always open.
#[derive(Debug, Clone)]
pub enum HintAction {
    Copy,
    Open,
    /// Typed into the pane, as a paste.
    Paste,
    /// Called with `{ text, pane }`.
    Lua(Rc<RegistryKey>),
}

/// A bind's `mode` option: `"copy"`, copy mode's own keys, or nothing.
/// Returns whether it is copy mode's, and the options without it.
fn copy_mode_opt(
    lua: &Lua,
    who: &str,
    keys: &str,
    opts: Option<Table>,
) -> mlua::Result<(bool, Option<Table>)> {
    let Some(t) = opts else {
        return Ok((false, None));
    };
    match t.get::<Value>("mode")? {
        Value::Nil => Ok((false, Some(t))),
        Value::String(m) if m.to_str()? == "copy" => {
            let rest = lua.create_table()?;
            for pair in t.pairs::<Value, Value>() {
                let (k, v) = pair?;
                if !matches!(&k, Value::String(s) if s.to_str().is_ok_and(|s| s == "mode")) {
                    rest.set(k, v)?;
                }
            }
            Ok((true, Some(rest)))
        }
        other => Err(rt_err(format!(
            "{who}(\"{keys}\"): mode = {} (the one mode a bind names is \"copy\"; a mode of your own takes its keys in ranma.mode)",
            match other {
                Value::String(s) => format!("\"{}\"", s.to_string_lossy()),
                v => v.type_name().to_string(),
            }
        ))),
    }
}

/// Parse `ranma.title_piece`'s definition, strictly.
fn parse_title_piece(lua: &Lua, name: &str, opts: &Table) -> mlua::Result<TitlePieceDef> {
    let who = format!("ranma.title_piece(\"{name}\")");
    if BUILTIN_PIECES.contains(&name) || name.starts_with(BADGE_PIECE) {
        return Err(rt_err(format!(
            "{who}: `{name}` is built in; list it in ranma.titlebar as it is"
        )));
    }
    let mut def = TitlePieceDef {
        render: None,
        text: None,
        style: None,
        hover_style: None,
        click: None,
        interval: None,
        priority: None,
    };
    let mut on_click = None;
    for pair in opts.pairs::<String, Value>() {
        let (k, v) = pair?;
        let bad = |what: &str| rt_err(format!("{who}: `{k}` must be {what}"));
        match (k.as_str(), v) {
            ("render", Value::Function(f)) => {
                def.render = Some(Rc::new(lua.create_registry_value(f)?));
            }
            ("render", _) => return Err(bad("a function of the pane")),
            ("text", Value::String(s)) => def.text = Some(s.to_str()?.to_string()),
            ("text", _) => return Err(bad("a string")),
            ("style", Value::String(s)) => def.style = Some(s.to_str()?.to_string()),
            ("hover_style", Value::String(s)) => {
                def.hover_style = Some(s.to_str()?.to_string());
            }
            ("style" | "hover_style", _) => return Err(bad("a role's name")),
            ("action", Value::String(s)) => {
                let a: Action = s
                    .to_str()?
                    .parse()
                    .map_err(|e| rt_err(format!("{who}: action: {e}")))?;
                def.click = Some(BindAction::Builtin(a));
            }
            ("action", Value::Function(f)) => {
                def.click = Some(BindAction::Lua(Rc::new(lua.create_registry_value(f)?)));
            }
            ("action", _) => return Err(bad("an action or a function")),
            ("on_click", Value::Function(f)) => {
                on_click = Some(BindAction::Lua(Rc::new(lua.create_registry_value(f)?)));
            }
            ("on_click", _) => return Err(bad("a function")),
            ("interval", Value::Integer(n)) if n > 0 => {
                def.interval = Some(std::time::Duration::from_secs(n as u64));
            }
            ("interval", Value::Number(n)) if n > 0.0 => {
                def.interval = Some(std::time::Duration::from_secs_f64(n));
            }
            ("interval", _) => return Err(bad("a positive number of seconds")),
            ("priority", Value::Integer(n)) if (0..=100).contains(&n) => {
                def.priority = Some(n as u8);
            }
            ("priority", _) => return Err(bad("a whole number from 0 to 100")),
            _ => {
                return Err(rt_err(format!(
                    "{who}: unknown option `{k}` (expected render, text, style, hover_style, action, on_click, interval, priority)"
                )));
            }
        }
    }
    match (def.render.is_some(), def.text.is_some()) {
        (true, true) => return Err(rt_err(format!("{who}: give render or text, not both"))),
        (false, false) => return Err(rt_err(format!("{who}: give render or text"))),
        _ => {}
    }
    if def.interval.is_some() && def.render.is_none() {
        return Err(rt_err(format!(
            "{who}: interval runs render again; a fixed text has nothing to run"
        )));
    }
    if let Some(c) = on_click {
        if def.click.is_some() {
            return Err(rt_err(format!("{who}: give action or on_click, not both")));
        }
        def.click = Some(c);
    }
    Ok(def)
}

/// Parse `ranma.toolbar`'s definition, strictly.
fn parse_toolbar(lua: &Lua, name: &str, def: &Table) -> mlua::Result<(ToolbarDef, bool)> {
    let who = format!("ranma.toolbar(\"{name}\")");
    let mut position = crate::toolbar::Position::Bottom;
    let mut size = crate::toolbar::Size::Normal;
    let mut show = false;
    let mut buttons = None;
    for pair in def.pairs::<String, Value>() {
        let (k, v) = pair?;
        match k.as_str() {
            "position" | "size" => {
                let v: String = lua
                    .from_value(v)
                    .map_err(|_| rt_err(format!("{who}: `{k}` must be a string")))?;
                let bad =
                    |expected: &str| rt_err(format!("{who}: {k} = \"{v}\" (expected {expected})"));
                if k == "position" {
                    position = lua
                        .from_value(Value::String(lua.create_string(&v)?))
                        .map_err(|_| bad("top, bottom or beside"))?;
                } else {
                    size = lua
                        .from_value(Value::String(lua.create_string(&v)?))
                        .map_err(|_| bad("normal or large"))?;
                }
            }
            "show" => match v {
                Value::Boolean(b) => show = b,
                other => {
                    return Err(rt_err(format!(
                        "{who}: `show` must be true or false, not {}",
                        other.type_name()
                    )));
                }
            },
            "buttons" => match v {
                Value::Table(t) => buttons = Some(t),
                other => {
                    return Err(rt_err(format!(
                        "{who}: `buttons` must be a list, not {}",
                        other.type_name()
                    )));
                }
            },
            _ => {
                return Err(rt_err(format!(
                    "{who}: unknown option `{k}` (expected position, size, show, buttons)"
                )));
            }
        }
    }
    let list = buttons.ok_or_else(|| rt_err(format!("{who}: `buttons` is required")))?;
    let mut out = Vec::new();
    for (i, entry) in list.sequence_values::<Value>().enumerate() {
        let n = i + 1;
        let Value::Table(b) = entry? else {
            return Err(rt_err(format!(
                "{who}: button {n} must be a table like {{ \"+\", \"new_pane\" }}"
            )));
        };
        let mut label = None;
        let mut action = None;
        let mut text = None;
        for pair in b.pairs::<Value, Value>() {
            let (k, v) = pair?;
            match (&k, v) {
                (Value::Integer(1), Value::String(s)) => label = Some(s.to_str()?.to_string()),
                (Value::Integer(2), Value::String(s)) => {
                    let s = s.to_str()?.to_string();
                    let a: Action = s
                        .parse()
                        .map_err(|e| rt_err(format!("{who}: button {n}: {e}")))?;
                    action = Some(BindAction::Builtin(a));
                }
                (Value::Integer(2), Value::Function(f)) => {
                    action = Some(BindAction::Lua(Rc::new(lua.create_registry_value(f)?)));
                }
                (Value::String(s), Value::String(t)) if s.to_str()? == "text" => {
                    text = Some(t.to_str()?.to_string());
                }
                (k, v) => {
                    let k = match k {
                        Value::String(s) => s.to_str()?.to_string(),
                        other => format!("{other:?}"),
                    };
                    return Err(rt_err(format!(
                        "{who}: button {n}: unexpected `{k}` ({}); a button is {{ label, action, text = \"...\" }}",
                        v.type_name()
                    )));
                }
            }
        }
        let (Some(label), Some(action)) = (label, action) else {
            return Err(rt_err(format!(
                "{who}: button {n} needs a label and an action (a string or a function)"
            )));
        };
        if label.is_empty() {
            return Err(rt_err(format!("{who}: button {n} has an empty label")));
        }
        out.push(Button {
            label: crate::toolbar::Label { label, text },
            action,
        });
    }
    if out.is_empty() {
        return Err(rt_err(format!("{who}: `buttons` is empty")));
    }
    Ok((
        ToolbarDef {
            position,
            size,
            buttons: out,
        },
        show,
    ))
}

/// A window rule: what to do with a pane whose command or title matches.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    /// Glob (`*`, `?`) matched against the command an `exec` pane was opened with.
    pub command: Option<String>,
    /// Glob matched against the pane's title, the first time the title matches.
    pub title: Option<String>,
    pub float: bool,
    /// Floating size in percent of the workspace, width and height.
    pub size: Option<(u16, u16)>,
    pub workspace: Option<u8>,
    /// With `workspace`: send it there without following.
    pub silent: bool,
    /// Globs matched later, when ranma reads what runs in a pane: its
    /// foreground program, its directory (`~/` for home), the host it is
    /// connected to.
    pub program: Option<String>,
    pub cwd: Option<String>,
    pub host: Option<String>,
    /// Name the pane, as `rename_pane`.
    pub name: Option<String>,
    /// A badge on the pane's border, as `pane:badge` with the owner `rules`.
    pub badge: Option<crate::screen::Badge>,
    /// Tab the pane into the group of this name in its workspace, starting
    /// it when there is none.
    pub group: Option<String>,
    /// Looks over the theme for this pane (DESIGN.md, "Looks a single pane
    /// may override"), as `pane:style` takes them.
    pub style: Option<toml::Table>,
}

impl Rule {
    pub fn matches_command(&self, cmd: &str) -> bool {
        self.command.as_deref().is_some_and(|g| glob(g, cmd))
    }
    pub fn matches_title(&self, title: &str) -> bool {
        !self.is_late() && self.title.as_deref().is_some_and(|g| glob(g, title))
    }
    /// Matched when what runs in the pane is read, not when it opens.
    pub fn is_late(&self) -> bool {
        self.program.is_some() || self.cwd.is_some() || self.host.is_some()
    }
    /// Every matcher the rule gives, against what was read of the pane.
    pub fn matches_late(
        &self,
        title: &str,
        program: Option<&str>,
        cwd: Option<&str>,
        host: Option<&str>,
    ) -> bool {
        let m = |g: &Option<String>, v: Option<&str>| match g {
            None => true,
            Some(g) => v.is_some_and(|v| glob(g, v)),
        };
        self.is_late()
            && m(&self.title, Some(title))
            && m(&self.program, program)
            && m(&self.cwd, cwd)
            && m(&self.host, host)
    }
}

/// `*` matches any run of characters, `?` any one; everything else is literal.
/// Case-sensitive, like the commands and titles it matches.
pub fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    // Iterative matcher with one backtrack point: linear enough for short globs.
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleSpec {
    command: Option<String>,
    title: Option<String>,
    float: Option<bool>,
    size: Option<Vec<u16>>,
    workspace: Option<u8>,
    silent: Option<bool>,
    program: Option<String>,
    cwd: Option<String>,
    host: Option<String>,
    name: Option<String>,
    badge: Option<Vec<String>>,
    group: Option<String>,
    style: Option<toml::Table>,
}

/// What `ranma.state()` answers with, filled in by the window manager before it
/// calls into Lua.
#[derive(Debug, Clone, Default)]
pub struct StateSnapshot {
    pub session: String,
    pub sessions: Vec<String>,
    pub workspace: u8,
    pub workspaces: Vec<u8>,
    /// The current session's named workspaces, empty ones included.
    pub names: Vec<(u8, String)>,
    /// Its hidden workspaces (`hide_workspace`).
    pub hidden: Vec<u8>,
    /// The bar modules on screen now.
    pub modules: Vec<String>,
    /// Layouts `init.lua` declares, and where saved ones are (read only when
    /// `ranma.layouts()` asks: this snapshot is made before every call).
    pub layouts: Vec<String>,
    pub layouts_dir: Option<std::path::PathBuf>,
    /// The profile in use, if any.
    pub profile: Option<String>,
    /// Every declared profile (`ranma.profiles()`); shared, not copied, as
    /// this snapshot is made before every call.
    pub profiles: Rc<[ProfileEntry]>,
    /// The current workspace is fullscreen.
    pub fullscreen: bool,
    /// The current workspace's layout, and whether it is its own
    /// (`workspace_layout`) rather than the `layout` setting.
    pub layout: &'static str,
    pub own_layout: bool,
    pub focused: Option<u64>,
    pub title: String,
    pub mode: &'static str,
    pub panes: usize,
    pub client: ClientFacts,
    /// A plugin screen kept over the reload and not taken back yet: its `id`
    /// (`ranma.screen_kept`).
    pub kept_screen: Option<String>,
}

/// What `ranma.client()` answers with: the terminal driving the screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientFacts {
    pub cols: u16,
    pub rows: u16,
    pub mobile: bool,
    pub remote: bool,
    /// A ranma around that terminal answered at attach (see `nestbar`).
    pub outer: bool,
    /// Its window has the desktop's focus (focus reports, `CSI ? 1004`);
    /// true until it says otherwise, which is also what a terminal that
    /// never reports gets.
    pub focused: bool,
}

impl ClientFacts {
    pub fn fill(&self, t: &Table) -> mlua::Result<()> {
        t.set("cols", self.cols)?;
        t.set("rows", self.rows)?;
        t.set("mobile", self.mobile)?;
        t.set("remote", self.remote)?;
        t.set("outer", self.outer)?;
        t.set("focused", self.focused)
    }
}

/// Present in the Lua state only while ranma is calling a bind, hook or module:
/// what `ranma.action`, `ranma.notify` and `ranma.state` read and write.
#[derive(Debug, Default)]
pub struct Runtime {
    /// What the call asked ranma to do, in the order asked.
    pub ops: Vec<Op>,
    /// Every pane, for `ranma.pane` and `ranma.panes`.
    pub panes: Vec<crate::luapane::PaneEntry>,
    pub notify: Option<String>,
    /// `ranma.toast` calls, in the order made.
    pub toasts: Vec<LuaToast>,
    pub state: StateSnapshot,
}

/// A `ranma.toast` call.
#[derive(Debug)]
pub struct LuaToast {
    pub text: String,
    pub urgent: bool,
    /// Seconds; the default when `None`.
    pub timeout: Option<f64>,
    /// Called when the toast is clicked, after it is dismissed.
    pub on_click: Option<Rc<RegistryKey>>,
    /// A mark before the text, and the style it takes by name (a role the
    /// theme declares, or normal, dim, accent, urgent; accent when unset).
    pub icon: Option<String>,
    pub icon_style: Option<String>,
    /// A second, dim line.
    pub detail: Option<String>,
}

/// One thing a Lua call asked for, done after it returns.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Action(Action),
    Pane(crate::layout::PaneId, crate::luapane::PaneRequest),
    Spawn(u64, crate::jobs::SpawnSpec),
    Kill(u64),
    Picker(crate::luaui::PickerSpec),
    Input(crate::luaui::InputSpec),
    Screen(Box<crate::luascreen::ScreenSpec>),
    ScreenSet(u64, Box<crate::luascreen::Update>),
    ScreenClose(u64),
    Tooltip(Option<crate::luaui::TooltipSpec>),
    /// The same on a bar module: its name, the title and the lines.
    BarTooltip(String, Option<String>, Vec<crate::screen::TipLine>),
    /// Put text on the clipboard of the terminal driving ranma (OSC 52).
    Copy(String),
    /// Run a bar module again now (`ranma.refresh_module`).
    RefreshModule(String),
    /// Stop a `pane:watch`.
    Unwatch(u64),
    /// Open a pane, as `ranma open` does (`ranma.open`).
    Open(Box<crate::ipc::OpenSpec>),
    /// Open a file of this machine on the machine at the keyboard
    /// (`ranma.open_here`).
    OpenHere(String),
    /// Download a file of this machine into the Downloads folder of the
    /// machine at the keyboard and open that folder (`ranma.download_here`).
    DownloadHere(String),
    /// Hold back the reloads a file change sets off (`ranma.hold_reload`).
    HoldReload(String),
    /// Let them go again (`ranma.release_reload`).
    ReleaseReload(String),
}

/// What the `ranma` global writes into while the config runs.
#[derive(Default, Clone)]
struct Builder {
    modes: HashMap<String, UserMode>,
    commands: std::collections::BTreeMap<String, UserCommand>,
    settings: Settings,
    binds: HashMap<Chord, Bind>,
    /// Binds and unbinds inside folders (`"g s"`), in the order made: put
    /// in their folders when the whole configuration has loaded.
    nested: Vec<(String, Vec<Chord>, Option<Bind>)>,
    /// Group names, in the order binds first named them.
    group_order: Vec<String>,
    global_binds: HashMap<Chord, Bind>,
    hooks: HashMap<Event, Vec<Rc<RegistryKey>>>,
    bar: BarLayout,
    titlebar: Option<TitleLayout>,
    title_pieces: HashMap<String, TitlePieceDef>,
    /// Badge owners declared with `ranma.badge_owner`, which a title row
    /// may place by name (`badge:<owner>`).
    badge_owners: Vec<String>,
    copy_binds: HashMap<Chord, Bind>,
    hint_patterns: Vec<HintPattern>,
    modules: HashMap<String, ModuleDef>,
    module_styles: HashMap<String, String>,
    module_hover_styles: HashMap<String, String>,
    module_fits: HashMap<String, ModuleFit>,
    /// `ranma.module(name, { format = ... })` over a module defined
    /// elsewhere, applied once the whole load is done (c515).
    module_formats: HashMap<String, String>,
    module_rails: HashMap<String, ModuleRail>,
    /// Modules a config set options on without defining them: each must be
    /// defined by the end of the load.
    module_options_only: Vec<String>,
    workspaces_shown: u8,
    workspaces_numbers_only: bool,
    separator_text: Option<String>,
    workspaces_nested_theme: bool,
    workspaces_nested: NestedWorkspaces,
    title_nested: bool,
    rules: Vec<Rule>,
    placements: Vec<(crate::placement::PolicyId, std::rc::Rc<mlua::RegistryKey>)>,
    mouse_binds: Vec<(crate::mouse::Spec, BindAction)>,
    session_accents: HashMap<String, theme::Color>,
    profiles: HashMap<String, Profile>,
    toolbars: Vec<(String, ToolbarDef)>,
    toolbars_shown: Vec<String>,
    layouts: std::collections::BTreeMap<String, crate::layouts::Spec>,
    /// `ranma.defer` and `ranma.every` made while loading, started with it.
    timers: crate::jobs::PendingTimers,
    /// `ranma.on("user:<name>", fn)`, by name.
    user_hooks: HashMap<String, Vec<Rc<RegistryKey>>>,
    /// Every `ranma.set` so far, merged as TOML: what the settings panel
    /// reads values from (`crate::options`).
    set_table: toml::Table,
    /// While a profile's setup runs: what its `ranma.set`s set, so the
    /// settings panel can say the profile sets it (card c485).
    setup_set: Option<toml::Table>,
    /// `set_table` as the built-in defaults left it, plus each plugin
    /// option's default.
    default_set: toml::Table,
    /// `ranma.option` declarations.
    plugin_options: Vec<crate::options::Opt>,
    /// Every package loaded so far, `pack/*/start/*` and `ranma.packadd`
    /// alike, as its canonical directory: a second packadd of one is a no-op.
    packages: Vec<PathBuf>,
    /// The packages `ranma.packadd` loaded, in order.
    added: Vec<PathBuf>,
    /// Their plugin files, failed ones included.
    added_loads: Vec<PluginLoad>,
}

pub struct Config {
    /// `ranma.mode`s by name.
    pub modes: HashMap<String, UserMode>,
    /// `ranma.command`s by name.
    pub commands: std::collections::BTreeMap<String, UserCommand>,
    pub settings: Settings,
    /// Keys looked up in WM mode, after the leader.
    pub binds: HashMap<Chord, Bind>,
    /// The which-key groups binds name (`{ group = "..." }`), in the order
    /// the configuration first names them.
    pub group_order: Vec<String>,
    /// Keys looked up outside WM mode, before the program sees them.
    pub global_binds: HashMap<Chord, Bind>,
    pub hooks: HashMap<Event, Vec<Rc<RegistryKey>>>,
    pub bar: BarLayout,
    /// The title row's pieces (`ranma.titlebar`), with a profile's over
    /// them; unset, the row is the theme's title format.
    pub titlebar: Option<TitleLayout>,
    /// `ranma.titlebar` as `init.lua` left it, before any profile.
    base_titlebar: Option<TitleLayout>,
    pub title_pieces: HashMap<String, TitlePieceDef>,
    /// Copy mode's keys (`ranma.bind(key, action, { mode = "copy" })`).
    pub copy_binds: HashMap<Chord, Bind>,
    /// `ranma.hint_pattern`s, in the order declared.
    pub hint_patterns: Vec<HintPattern>,
    pub modules: HashMap<String, ModuleDef>,
    /// A module's `style`: the role it stands on, a pill of its ground.
    pub module_styles: HashMap<String, String>,
    /// A module's `hover_style`: the role of its text under the pointer.
    pub module_hover_styles: HashMap<String, String>,
    /// A module's `priority`, `min_width` and `max_width` (card c447).
    pub module_fits: HashMap<String, ModuleFit>,
    pub module_rails: HashMap<String, ModuleRail>,
    /// The `separator` module's text (`ranma.module("separator", { text })`,
    /// card c499); `│` unless given.
    pub separator_text: String,
    /// The workspaces module shows 1 to this many even when empty (`show`:
    /// "occupied" 0, "all" 10, or a number).
    pub workspaces_shown: u8,
    /// The workspaces module shows ` 3 ` for an unnamed workspace, not
    /// ` 3:nvim ` (the program in its focused pane).
    /// The workspaces of ranmas inside drawn in the theme's workspace
    /// formats (`nested_format = "theme"`), not `n:name` (card c465).
    pub workspaces_nested_theme: bool,
    pub workspaces_numbers_only: bool,
    /// Which workspaces show the workspaces of a ranma inside them.
    pub workspaces_nested: NestedWorkspaces,
    /// The `title` module shows the focused pane's title when that pane is a
    /// ranma reporting to this one (which shows it on its own border too).
    pub title_nested: bool,
    /// In the order written; every matching rule applies, later ones last.
    pub rules: Vec<Rule>,
    /// `ranma.mouse` binds, the latest for a spec winning.
    pub mouse_binds: Vec<(crate::mouse::Spec, BindAction)>,
    /// `ranma.placement`s, in the order declared: a policy and its function.
    pub placements: Vec<(crate::placement::PolicyId, std::rc::Rc<mlua::RegistryKey>)>,
    /// `ranma.session(name, { accent = ... })`: a session's colour, by name.
    pub session_accents: HashMap<String, theme::Color>,
    /// `ranma.layout` definitions, by name (DESIGN.md, "Layouts").
    pub layouts: std::collections::BTreeMap<String, crate::layouts::Spec>,
    pub theme: Theme,
    /// `ranma.profile` definitions, by name.
    pub profiles: HashMap<String, Profile>,
    /// The same, by name, as `ranma.profiles()` hands them out.
    pub profile_entries: Rc<[ProfileEntry]>,
    /// The profile in use, applied over `base`.
    pub profile: Option<String>,
    /// The layout the profile in use names in its `set`, if it does: it wins
    /// over a workspace's own (`workspace_layout`) as well as the setting.
    profile_layout: Option<Layout>,
    /// The settings, bar and shown toolbars as `init.lua` left them, before
    /// any profile.
    base: (Settings, BarLayout, Vec<String>),
    /// The theme as the configuration left it, before any profile's keys.
    base_theme: Theme,
    /// `ranma.toolbar` definitions, in the order written.
    pub toolbars: Vec<(String, ToolbarDef)>,
    /// The toolbars shown now, by name, in definition order.
    pub toolbars_shown: Vec<String>,
    /// The user's init.lua, if one was found and run.
    pub source: Option<PathBuf>,
    /// Every plugin file found, in the order sourced, failed ones included:
    /// `pack/*/start/*` and `plugin/`, then what `ranma.packadd` loaded.
    pub plugins: Vec<PluginLoad>,
    /// The packages `ranma.packadd` loaded, which live wherever a plugin
    /// manager put them: watched like the config directory.
    pub packages: Vec<PathBuf>,
    /// hako: off, loaded from where, or wanted and not cloned yet.
    pub hako: crate::hako::State,
    /// What loaded but deserves a word: settings.toml naming an option
    /// nothing declares.
    pub warnings: Vec<String>,
    /// Why `init.lua` did not load when ranma started: it runs on the
    /// built-in defaults until a save makes it load (card c470).
    pub load_error: Option<String>,
    /// Every option and the layers its value comes from (`crate::options`).
    pub values: Values,
    /// Stops a Lua call that runs too long; armed by every call into `lua`.
    pub watchdog: Watchdog,
    /// Its timers and the processes it spawned (`crate::jobs`).
    pub jobs: crate::jobs::Jobs,
    /// `ranma.on("user:<name>")` listeners.
    user_events: UserEvents,
    /// Owns every Lua function referenced by `binds` and `hooks`.
    pub lua: Lua,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("settings", &self.settings)
            .field("binds", &self.binds.len())
            .field("theme", &self.theme.name)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl Config {
    /// Each plugin event with listeners, and how many, by name.
    pub fn user_hooks(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = self
            .user_events
            .hooks
            .borrow()
            .iter()
            .map(|(n, v)| (n.clone(), v.len()))
            .collect();
        out.sort();
        out
    }

    /// Use the profile `name` over the base configuration, or none: the
    /// settings and bar are rebuilt from the base each time, so nothing a
    /// profile changed outlives it.
    pub fn toolbar(&self, name: &str) -> Option<&ToolbarDef> {
        self.toolbars
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, t)| t)
    }

    /// Show, hide or flip a toolbar until the next profile switch.
    pub fn show_toolbar(&mut self, name: &str, show: Option<bool>) -> Result<(), String> {
        if self.toolbar(name).is_none() {
            let known: Vec<&str> = self.toolbars.iter().map(|(n, _)| n.as_str()).collect();
            return Err(format!(
                "no toolbar `{name}` (defined: {})",
                if known.is_empty() {
                    "none".into()
                } else {
                    known.join(", ")
                }
            ));
        }
        let shown = self.toolbars_shown.iter().any(|n| n == name);
        let want = show.unwrap_or(!shown);
        self.toolbars_shown.retain(|n| n != name);
        if want {
            self.toolbars_shown.push(name.to_string());
            let defs = &self.toolbars;
            self.toolbars_shown
                .sort_by_key(|s| defs.iter().position(|(n, _)| n == s));
        }
        Ok(())
    }

    pub fn use_profile(&mut self, name: Option<&str>) -> Result<(), String> {
        let (mut settings, mut bar, mut toolbars) = self.base.clone();
        let mut titlebar = self.base_titlebar.clone();
        let mut theme = self.base_theme.clone();
        let mut profile_layout = None;
        if let Some(name) = name {
            let Some(p) = self.profiles.get(name) else {
                return Err(self.unknown_profile(name));
            };
            profile_layout = p.set.layout;
            apply_settings(&mut settings, p.set.clone(), &format!("profile `{name}`"))?;
            apply_bar(&mut bar, p.bar.clone());
            if let Some(t) = &p.titlebar {
                apply_titlebar(&mut titlebar, t.clone());
            }
            if let Some(t) = &p.toolbars {
                toolbars = t.clone();
            }
            if let Some(t) = &p.built {
                theme = t.clone();
            }
        }
        self.theme = theme;
        self.settings = settings;
        self.bar = bar;
        self.titlebar = titlebar;
        self.toolbars_shown = toolbars;
        self.profile = name.map(str::to_string);
        self.profile_layout = profile_layout;
        let layer = name.and_then(|n| Some(self.profiles.get(n)?.layer(n)));
        self.values.0.borrow_mut().layers.profile = layer;
        Ok(())
    }

    /// The roles the bar and title row in use name and the theme in use does
    /// not define, each with who named it, in the order the layout names
    /// them. A role is a reference into the theme, and themes are meant to
    /// be swapped, so a missing one is drawn as `normal` and said, never a
    /// config error (DESIGN.md, "A role the theme lacks is drawn as normal").
    /// Asked of the configuration as it is put in use (a load, a profile
    /// switch), when the theme is final: a profile's setup may set it after
    /// the `ranma.module` that names the role.
    pub fn missing_roles(&self) -> Vec<(String, Vec<String>)> {
        self.missing_roles_in(&self.theme)
    }

    /// [`Config::missing_roles`] against another theme: what `choose_theme`
    /// says on a theme's row before it is chosen.
    pub fn missing_roles_in(&self, theme: &Theme) -> Vec<(String, Vec<String>)> {
        let roles = &theme.roles;
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        let mut note = |role: &str, who: String| {
            if crate::bar::Style::from_name(role, roles).is_some() {
                return;
            }
            match out.iter_mut().find(|(r, _)| r == role) {
                Some((_, whos)) => {
                    if !whos.contains(&who) {
                        whos.push(who);
                    }
                }
                None => out.push((role.to_string(), vec![who])),
            }
        };
        let group_name = |names: &[String]| match names {
            [] => "an empty group".to_string(),
            [one] => format!("group {one}"),
            [first, ..] => format!("group {first}…"),
        };
        let titlebar = self
            .titlebar
            .iter()
            .flat_map(|t| [&t.left, &t.center, &t.right]);
        for side in [&self.bar.left, &self.bar.center, &self.bar.right] {
            for e in side {
                if let TitleEntry::Group {
                    pieces,
                    style: Some(st),
                    ..
                } = e
                {
                    note(st, group_name(pieces));
                }
                for n in e.names() {
                    if let Some(st) = self.module_styles.get(n) {
                        note(st, n.clone());
                    }
                    if let Some(st) = self.module_hover_styles.get(n) {
                        note(st, format!("{n} (hover)"));
                    }
                }
            }
        }
        for side in titlebar {
            for e in side {
                if let TitleEntry::Group {
                    pieces,
                    style: Some(st),
                    ..
                } = e
                {
                    note(st, format!("title {}", group_name(pieces)));
                }
                for n in e.names() {
                    let Some(def) = self.title_pieces.get(n) else {
                        continue;
                    };
                    if let Some(st) = &def.style {
                        note(st, format!("piece {n}"));
                    }
                    if let Some(st) = &def.hover_style {
                        note(st, format!("piece {n} (hover)"));
                    }
                }
            }
        }
        out
    }

    /// [`Config::missing_roles`] as the one warning a load gives: the theme,
    /// the roles it lacks, and who is drawn as normal for it.
    pub fn role_warning(&self) -> Option<String> {
        let missing = self.missing_roles();
        if missing.is_empty() {
            return None;
        }
        // Named as the table to add, `[roles.lit]`: a bare `lit` read as a
        // key the theme's root lacks.
        let roles: Vec<String> = missing
            .iter()
            .map(|(r, _)| format!("`[roles.{r}]`"))
            .collect();
        let mut who: Vec<&str> = Vec::new();
        for w in missing.iter().flat_map(|(_, w)| w) {
            if !who.contains(&w.as_str()) {
                who.push(w);
            }
        }
        Some(format!(
            "theme {} has no {}: {} drawn as normal",
            self.theme.name,
            roles.join(", "),
            who.join(", ")
        ))
    }

    /// What to do about [`Config::role_warning`]: which file takes the
    /// tables, what goes in one, and an example. The warning alone named a
    /// role and left a user to find out a role is a table, and what a table
    /// holds. `config_dir` is where the theme files are, for the path.
    pub fn role_fix(&self, config_dir: Option<&Path>) -> Option<String> {
        let missing = self.missing_roles();
        let first = &missing.first()?.0;
        let tables: Vec<String> = missing
            .iter()
            .map(|(r, _)| format!("[roles.{r}]"))
            .collect();
        let (them, each) = if tables.len() == 1 {
            ("it", "")
        } else {
            ("them", "each ")
        };
        let name = &self.theme.name;
        let file = |n: &str| {
            let path = config_dir.map_or_else(
                || PathBuf::from("themes").join(format!("{n}.toml")),
                |d| d.join("themes").join(format!("{n}.toml")),
            );
            crate::layouts::tilde(&path, dirs::home_dir().as_deref())
        };
        let place = if name == theme::DEFAULT_THEME_NAME {
            format!(
                "{name} is built in: make {} with inherits = \"{name}\" and add {them} there",
                file("mine")
            )
        } else {
            format!("add {them} to {}", file(name))
        };
        Some(format!(
            "{place}, {each}with any of fg (text colour), bg (ground), styles (bold, italic, underline...). Example: {} fg = \"#7aa2f7\" styles = [\"bold\"]",
            format_args!("[roles.{first}]")
        ))
    }

    /// What a switch to a profile nobody declared says.
    pub fn unknown_profile(&self, name: &str) -> String {
        let mut known: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
        known.sort_unstable();
        format!(
            "no profile `{name}` (defined: {})",
            if known.is_empty() {
                "none".into()
            } else {
                known.join(", ")
            }
        )
    }

    /// The profile has a `setup`, so a switch to or from it is a reload: a
    /// setup's changes are part of the load, not an overlay to take off.
    pub fn profile_reloads(&self, name: Option<&str>) -> bool {
        name.and_then(|n| self.profiles.get(n))
            .is_some_and(|p| p.setup.is_some())
    }

    /// The layout a workspace whose own layout is `own` is laid out in: the
    /// profile's when it names one, else its own, else the setting. A profile
    /// is the screen's (a phone's monocle), so one workspace pinned to master
    /// at the desk must not keep three columns on 39 cells; the pin is kept
    /// and is back when the profile goes.
    pub fn layout_for(&self, own: Option<Layout>) -> Layout {
        self.profile_layout.or(own).unwrap_or(self.settings.layout)
    }

    /// The profile in use names a layout, so no workspace's own applies.
    pub fn profile_sets_layout(&self) -> bool {
        self.profile_layout.is_some()
    }
}

/// Every profile, sorted by name, for `ranma.profiles()`.
fn profile_entries(profiles: &HashMap<String, Profile>) -> Rc<[ProfileEntry]> {
    let mut v: Vec<ProfileEntry> = profiles
        .iter()
        .map(|(name, p)| ProfileEntry {
            name: name.clone(),
            source: p.source.as_ref().map(|(s, _)| s.clone()),
            line: p.source.as_ref().map(|(_, l)| *l),
            declared: p.declared.clone(),
            reloads: p.setup.is_some(),
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v.into()
}

/// `$RANMA_CONFIG_DIR`, else `$XDG_CONFIG_HOME/ranma` (`~/.config/ranma`).
pub fn config_dir() -> Option<PathBuf> {
    std::env::var_os("RANMA_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::os::config_home().map(|d| d.join("ranma")))
}

fn rt_err(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(msg.into())
}

/// `ranma.open`'s table, read as strictly as `ranma open`'s flags: the same
/// names (underscores for dashes), each checked, an unknown one refused.
fn open_spec(t: &Table) -> mlua::Result<crate::ipc::OpenSpec> {
    let bad = |k: &str, why: &str| rt_err(format!("ranma.open: `{k}` {why}"));
    let mut spec = crate::ipc::OpenSpec::default();
    let mut side = None;
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let Value::String(k) = k else {
            return Err(rt_err("ranma.open: takes a table of named options"));
        };
        let k = k.to_str()?.to_string();
        let text = |v: &Value| match v {
            Value::String(s) => Ok(s.to_str()?.to_string()),
            _ => Err(bad(&k, &format!("must be a string, not {}", v.type_name()))),
        };
        match k.as_str() {
            "command" => spec.command = Some(text(&v)?),
            "name" => spec.name = Some(text(&v)?),
            "session" => spec.session = Some(text(&v)?),
            "workspace_name" => spec.workspace_name = Some(text(&v)?),
            "cwd" => {
                let c = text(&v)?;
                let path = match c.strip_prefix("~") {
                    Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                        let home =
                            dirs::home_dir().ok_or_else(|| bad(&k, "has `~` and no home"))?;
                        home.join(rest.trim_start_matches('/'))
                    }
                    _ => PathBuf::from(&c),
                };
                // ranma's own directory means nothing to a plugin.
                if !path.is_absolute() {
                    return Err(bad(&k, "must be absolute or start with `~/`"));
                }
                spec.cwd = Some(path);
            }
            "workspace" => {
                let w = match &v {
                    Value::Integer(n) => n.to_string(),
                    _ => text(&v)?,
                };
                spec.workspace =
                    Some(crate::action::parse_workspace(&w).map_err(|e| bad(&k, &e.to_string()))?);
            }
            "accent" => {
                spec.accent = Some(
                    text(&v)?
                        .parse::<crate::theme::Color>()
                        .map_err(|e| bad(&k, &e.to_string()))?,
                )
            }
            "background" => match v {
                Value::Boolean(b) => spec.background = b,
                _ => return Err(bad(&k, "must be true or false")),
            },
            "float" => {
                let pct = |v: Value| match v {
                    Value::Integer(n) if (10..=100).contains(&n) => Some(n as u8),
                    _ => None,
                };
                let size = match v {
                    Value::Table(wh) if wh.raw_len() == 2 => {
                        pct(wh.raw_get(1)?).zip(pct(wh.raw_get(2)?))
                    }
                    one @ Value::Integer(_) => pct(one).map(|n| (n, n)),
                    _ => None,
                };
                spec.float = Some(size.ok_or_else(|| {
                    bad(
                        &k,
                        "is { width, height } (or one number for both), each 10-100 percent",
                    )
                })?);
            }
            "beside" => match v {
                Value::Integer(n) if n > 0 => {
                    spec.beside = Some((n as u64, crate::action::Dir::Right))
                }
                _ => return Err(bad(&k, "must be a pane id")),
            },
            "side" => side = Some(text(&v)?),
            _ => {
                return Err(rt_err(format!(
                    "ranma.open: unknown option `{k}` (expected command, cwd, name, session, \
                     workspace, workspace_name, accent, background, float, beside, side)"
                )));
            }
        }
    }
    if let Some(side) = side {
        let Some((pane, _)) = spec.beside else {
            return Err(bad("side", "needs `beside`"));
        };
        match format!("new_pane {side}").parse() {
            Ok(Action::NewPaneAt(d)) => spec.beside = Some((pane, d)),
            _ => {
                return Err(bad(
                    "side",
                    &format!("`{side}` is not left, right, up or down"),
                ));
            }
        }
    }
    Ok(spec)
}

/// The error for a function that builds the configuration called once it has
/// been built: from a bind, hook, module or timer. The traceback names which.
/// One bind as `ranma.bind` spells it, and each of a `ranma.mode`'s: the
/// keys (one chord, or `"g s"`: chords inside the folder on `g`), the bind,
/// and whether it is global (`global_ok`: only `ranma.bind` takes that
/// option, and folders).
fn parse_bind(
    lua: &Lua,
    keys: &str,
    action: Value,
    opts: Option<&Table>,
    who: &str,
    global_ok: bool,
) -> mlua::Result<(Vec<Chord>, Bind, bool)> {
    let path: Vec<Chord> = keys
        .split_whitespace()
        .map(|k| {
            k.parse()
                .map_err(|e| rt_err(format!("{who}: key `{keys}`: {e}")))
        })
        .collect::<mlua::Result<_>>()?;
    if path.is_empty() {
        return Err(rt_err(format!("{who}: no key given")));
    }
    if path.len() > 1 && !global_ok {
        return Err(rt_err(format!(
            "{who}: key `{keys}`: keys inside a folder are bound with ranma.bind"
        )));
    }
    let backspace = Chord {
        key: crate::keys::Key::Backspace,
        mods: crate::keys::Mods::default(),
    };
    if path.len() > 1 && path.last() == Some(&backspace) {
        return Err(rt_err(format!(
            "{who}(\"{keys}\"): backspace goes up a level inside a folder and cannot be bound there"
        )));
    }
    let mut exit_override: Option<bool> = None;
    let mut global = false;
    let mut desc: Option<String> = None;
    let mut group: Option<String> = None;
    // A folder is a table in the action's place, which takes its group too.
    let folder = match &action {
        Value::Table(t) if global_ok => {
            let mut name: Option<String> = None;
            for pair in t.pairs::<String, Value>() {
                let (k, v) = pair?;
                match (k.as_str(), v) {
                    ("folder", Value::String(n)) => name = Some(n.to_str()?.to_string()),
                    ("group", Value::String(g)) => group = Some(g.to_str()?.to_string()),
                    (k @ ("folder" | "group"), other) => {
                        return Err(rt_err(format!(
                            "{who}(\"{keys}\"): `{k}` must be a string, not {}",
                            other.type_name()
                        )));
                    }
                    (k, _) => {
                        return Err(rt_err(format!(
                            "{who}(\"{keys}\"): a folder takes `folder` and `group`, not `{k}` (its name is its description)"
                        )));
                    }
                }
            }
            let name = name.ok_or_else(|| {
                rt_err(format!(
                    "{who}(\"{keys}\"): a table in the action's place is a folder: {{ folder = NAME }}"
                ))
            })?;
            check_heading(who, keys, "folder", &name)?;
            Some(name)
        }
        _ => None,
    };
    let expected = match (folder.is_some(), global_ok) {
        (true, _) => "group",
        (false, true) => "exit, global, desc, group",
        (false, false) => "exit, desc",
    };
    if let Some(t) = opts {
        crate::renames::lua_table(
            crate::renames::Kind::BindOption,
            t,
            &crate::renames::lua_where(lua, &format!("{who}(\"{keys}\")")),
        )?;
        for pair in t.pairs::<String, Value>() {
            let (k, v) = pair?;
            match (k.as_str(), v) {
                ("group", Value::String(g)) if global_ok => {
                    group = Some(g.to_str()?.to_string());
                }
                ("exit", Value::Boolean(b)) if folder.is_none() => exit_override = Some(b),
                ("global", Value::Boolean(b)) if global_ok && folder.is_none() => global = b,
                ("desc", Value::String(d)) if folder.is_none() => {
                    desc = Some(d.to_str()?.to_string());
                }
                (k @ ("desc" | "group"), other)
                    if folder.is_none() && (k == "desc" || global_ok) =>
                {
                    return Err(rt_err(format!(
                        "{who}(\"{keys}\"): `{k}` must be a string, not {}",
                        other.type_name()
                    )));
                }
                ("exit", other) | ("global", other)
                    if folder.is_none() && (k != "global" || global_ok) =>
                {
                    return Err(rt_err(format!(
                        "{who}(\"{keys}\"): `{k}` must be true or false, not {}",
                        other.type_name()
                    )));
                }
                _ => {
                    return Err(rt_err(format!(
                        "{who}: unknown option `{k}` (expected {expected})"
                    )));
                }
            }
        }
    }
    if let Some(g) = &group {
        check_heading(who, keys, "group", g)?;
    }
    if global && path.len() > 1 {
        return Err(rt_err(format!(
            "{who}(\"{keys}\"): a key inside a folder cannot be global"
        )));
    }
    let bind = match (folder, action) {
        (Some(name), _) => Bind {
            action: BindAction::Folder(Folder {
                name,
                binds: HashMap::new(),
            }),
            exits_mode: false,
            exit: None,
            label: "folder".into(),
            desc: None,
            group,
        },
        (None, Value::String(s)) => {
            let s = s.to_str()?.to_string();
            let parsed: Action = s
                .parse()
                .map_err(|e| rt_err(format!("{who}(\"{keys}\"): {e}")))?;
            Bind {
                exits_mode: exit_override.unwrap_or(parsed.exits_mode_by_default()),
                exit: exit_override,
                action: BindAction::Builtin(parsed),
                label: s,
                desc,
                group,
            }
        }
        (None, Value::Function(f)) => Bind {
            action: BindAction::Lua(Rc::new(lua.create_registry_value(f)?)),
            exits_mode: exit_override.unwrap_or(false),
            exit: exit_override,
            label: "<lua function>".into(),
            desc,
            group,
        },
        (None, other) => {
            return Err(rt_err(format!(
                "{who}(\"{keys}\"): action must be a string or a function, not {}",
                other.type_name()
            )));
        }
    };
    Ok((path, bind, global))
}

/// A folder's or a group's name: a heading in the which-key hint, so
/// something to read and at most as wide as a name there.
fn check_heading(who: &str, keys: &str, what: &str, name: &str) -> mlua::Result<()> {
    let w = unicode_width::UnicodeWidthStr::width(name);
    if name.trim().is_empty() || w > crate::whichkey::NAME_MAX {
        return Err(rt_err(format!(
            "{who}(\"{keys}\"): a {what} name is 1 to {} cells, not `{name}`",
            crate::whichkey::NAME_MAX
        )));
    }
    Ok(())
}

fn loading_only() -> mlua::Error {
    rt_err(
        "this only works while the configuration loads (init.lua or a plugin), \
         not from a bind, hook, module or timer",
    )
}

/// Apply what `ranma.set` (or a profile's `set`, as `who`) names to `s`.
fn apply_settings(s: &mut Settings, patch: SettingsPatch, who: &str) -> Result<(), String> {
    if let Some(leader) = patch.leader {
        s.leader = leader
            .parse()
            .map_err(|e| format!("{who}: leader `{leader}`: {e}"))?;
    }
    if let Some(t) = patch.theme {
        s.theme = t;
    }
    if let Some(l) = patch.layout {
        s.layout = l;
    }
    if let Some(r) = patch.master_ratio {
        if !(0.1..=0.9).contains(&r) {
            return Err(format!(
                "{who}: master_ratio must be between 0.1 and 0.9, not {r}"
            ));
        }
        s.master_ratio = r;
    }
    if let Some(m) = patch.scroll_min {
        if !(20..=500).contains(&m) {
            return Err(format!(
                "{who}: scroll_min must be between 20 and 500 cells, not {m}"
            ));
        }
        s.scroll_min = m;
    }
    if let Some(ws) = patch.scroll_widths {
        if !(1..=6).contains(&ws.len()) {
            return Err(format!(
                "{who}: scroll_widths takes 1 to 6 widths, not {}",
                ws.len()
            ));
        }
        s.scroll_widths = ws
            .iter()
            .map(|w| w.parse(s.scroll_min, &format!("{who}: scroll_widths")))
            .collect::<Result<_, _>>()?;
    }
    if let Some(w) = patch.scroll_width {
        s.scroll_width = w.parse(s.scroll_min, &format!("{who}: scroll_width"))?;
    }
    if let Some(c) = patch.scroll_center {
        s.scroll_center = c;
    }
    if let Some(p) = patch.preserve_split {
        s.preserve_split = p;
    }
    if let Some(on) = patch.splash {
        s.splash = on;
    }
    if let Some(secs) = patch.pane_idle {
        if !(0.5..=3600.0).contains(&secs) {
            return Err(format!(
                "{who}: pane_idle must be 0.5 to 3600 seconds, not {secs}"
            ));
        }
        s.pane_idle = std::time::Duration::from_secs_f64(secs);
    }
    if let Some(r) = patch.remain_on_exit {
        s.remain_on_exit = r;
    }
    if let Some(on) = patch.monitor_activity {
        s.monitor_activity = on;
    }
    if let Some(secs) = patch.monitor_silence {
        if !(1.0..=86400.0).contains(&secs) {
            return Err(format!(
                "{who}: monitor_silence must be 1 to 86400 seconds, not {secs}"
            ));
        }
        s.monitor_silence = std::time::Duration::from_secs_f64(secs);
    }
    if patch.shell.is_some() {
        s.shell = patch.shell;
    }
    if let Some(n) = patch.scrollback_lines {
        s.scrollback_lines = n;
    }
    if let Some(w) = patch.word_separators {
        if w.chars().any(|c| c.is_control() && c != '\t') {
            return Err(format!(
                "{who}: word_separators: no control characters but the tab"
            ));
        }
        s.word_separators = w;
    }
    if let Some(a) = patch.hint_alphabet {
        let mut seen = std::collections::HashSet::new();
        if a.chars().count() < 2
            || !a
                .chars()
                .all(|c| c.is_lowercase() && c.is_alphabetic() && seen.insert(c))
        {
            return Err(format!(
                "{who}: hint_alphabet `{a}`: two lowercase letters at least, none twice (capitals open what a label picks)"
            ));
        }
        s.hint_alphabet = a;
    }
    if let Some(u) = patch.hint_urls {
        s.hint_urls = u;
    }
    if let Some(ms) = patch.mouse_double_click {
        if !(100..=2000).contains(&ms) {
            return Err(format!(
                "{who}: mouse_double_click must be 100 to 2000 milliseconds, not {ms}"
            ));
        }
        s.mouse_double_click = std::time::Duration::from_millis(ms);
    }
    for (key, given, at) in [
        (
            "bar_open_delay",
            patch.bar_open_delay,
            &mut s.bar_open_delay,
        ),
        (
            "bar_close_delay",
            patch.bar_close_delay,
            &mut s.bar_close_delay,
        ),
        (
            "bar_tooltip_delay",
            patch.bar_tooltip_delay,
            &mut s.bar_tooltip_delay,
        ),
    ] {
        let Some(ms) = given else { continue };
        if ms > 5000 {
            return Err(format!(
                "{who}: {key} must be 0 to 5000 milliseconds, not {ms}"
            ));
        }
        *at = std::time::Duration::from_millis(ms);
    }
    if let Some(n) = patch.buffers_kept {
        if !(1..=crate::app::BUFFERS_MAX).contains(&n) {
            return Err(format!(
                "{who}: buffers_kept must be 1 to {}, not {n}",
                crate::app::BUFFERS_MAX
            ));
        }
        s.buffers_kept = n;
    }
    if let Some(o) = patch.logs_open {
        s.logs_open = o;
    }
    if let Some(p) = patch.profile {
        s.start_profile = Some(p).filter(|p| !p.is_empty());
    }
    if let Some(b) = patch.nested_bar {
        s.nested_bar = b;
    }
    if let Some(n) = patch.mouse_wheel_lines {
        if !(1..=50).contains(&n) {
            return Err(format!("{who}: mouse_wheel_lines must be 1 to 50, not {n}"));
        }
        s.mouse_wheel_lines = n;
    }
    if let Some(w) = patch.wm_mode {
        if let Some(sticky) = w.sticky {
            s.wm_mode_sticky = sticky;
        }
        if let Some(at) = w.hint_at {
            s.wm_mode_hint_at = at;
        }
        match w.hint {
            None => {}
            Some(HintSetting::On(false)) => s.wm_mode_hint = None,
            Some(HintSetting::On(true)) => {
                s.wm_mode_hint = Some(std::time::Duration::from_millis(500))
            }
            Some(HintSetting::After(secs)) if (0.0..=10.0).contains(&secs) => {
                s.wm_mode_hint = Some(std::time::Duration::from_secs_f64(secs))
            }
            Some(HintSetting::After(secs)) => {
                return Err(format!(
                    "{who}: wm_mode.hint must be false or seconds from 0 to 10, not {secs}"
                ));
            }
        }
    }
    if let Some(m) = patch.mouse {
        s.mouse = m;
    }
    if let Some(u) = patch.updates {
        s.updates = u;
    }
    if let Some(n) = patch.nested {
        s.nested = n;
    }
    if let Some(p) = patch.plugin_manager {
        s.plugin_manager = p;
    }
    if let Some(h) = patch.title_host {
        s.title_host = h;
    }
    if let Some(c) = patch.theme_colors {
        s.theme_colors = c;
    }
    if let Some(r) = patch.restore {
        s.restore = r;
    }
    if let Some(on) = patch.windows_clipboard {
        s.windows_clipboard = on;
    }
    if let Some(on) = patch.system_clipboard {
        s.system_clipboard = on;
    }
    if let Some(t) = patch.toasts {
        if let Some(p) = t.position {
            s.toast_position = p;
        }
        if let Some(on) = t.pause_on_hover {
            s.toast_pause_on_hover = on;
        }
        if let Some(secs) = t.timeout {
            if !(0.5..=3600.0).contains(&secs) {
                return Err(format!(
                    "{who}: toasts.timeout must be 0.5 to 3600 seconds, not {secs}"
                ));
            }
            s.toast_timeout = std::time::Duration::from_secs_f64(secs);
        }
    }
    if let Some(p) = patch.paste {
        if let Some(u) = p.upload {
            s.paste_upload = u;
        }
        if let Some(c) = p.image_command {
            if c.trim().is_empty() {
                return Err(format!("{who}: paste.image_command is empty"));
            }
            s.paste_image_command = Some(c);
        }
    }
    if let Some(kinds) = patch.open_here_kinds {
        if let Some(k) = kinds.iter().find(|k| !crate::fetch::known_kind(k)) {
            return Err(format!(
                "{who}: open_here_kinds: `{k}` is not a kind ranma can check; it takes {} and {}",
                crate::fetch::DEFAULT_KINDS.join(", "),
                crate::fetch::TEXT_KINDS.join(", ")
            ));
        }
        s.open_here_kinds = kinds;
    }
    if let Some(k) = patch.outer_leader {
        s.outer_leader = k
            .parse()
            .map_err(|e| format!("{who}: outer_leader `{k}`: {e}"))?;
    }
    if s.outer_leader == s.leader {
        return Err(format!(
            "{who}: outer_leader must differ from leader (it reaches past a nested ranma)"
        ));
    }
    if let Some(h) = patch.update_check_hours {
        if h.is_nan() || h <= 0.0 {
            return Err(format!(
                "{who}: update_check_hours must be positive, not {h}"
            ));
        }
        s.update_check_hours = h;
    }
    Ok(())
}

/// Apply what `ranma.bar` (or a profile's `bar`) names to `bar`.
fn apply_bar(bar: &mut BarLayout, patch: BarPatch) {
    if let Some(v) = patch.left {
        bar.left = v;
    }
    if let Some(v) = patch.center {
        bar.center = v;
    }
    if let Some(v) = patch.right {
        bar.right = v;
    }
    if let Some(s) = patch.size {
        bar.size = s;
    }
    if let Some(n) = patch.center_min {
        bar.center_min = n;
    }
}

/// What `ranma.has` answers true for: features a plugin may need to test
/// for, named once and never removed before 1.0 (DESIGN.md, "What a release
/// promises not to break"). A new feature a plugin could depend on adds its
/// name here, and to CONFIG.md's table, in the same change.
pub const CAPABILITIES: &[&str] = &[
    "action.keyboard",
    "action.toolbar_target",
    "action.unname_workspace",
    "badge_owner",
    "border.gradient",
    "download_here",
    "hint_pattern",
    "hold_reload",
    "hook.before_close",
    "hook.float_change",
    "hook.layout_change",
    "hook.pane_resize",
    "hook.profile_change",
    "hook.screen_change",
    "hook.workspace_rename",
    "latch.tap",
    "mode.cursor",
    "mode.pass",
    "module.fields",
    "module.nested",
    "module.rail",
    "mouse",
    "open",
    "open_here",
    "pane.alt_screen",
    "pane.cursor",
    "pane.state",
    "pane.style",
    "placement",
    "profile.setup",
    "profile.theme_base",
    "profiles",
    "rule.group",
    "rule.match",
    "rule.style",
    "screen.fold",
    "screen.footer",
    "screen.keep",
    "screen.rule",
    "theme.palette",
    "theme.roles",
    "titlebar",
    "toast.detail",
    "toast.icon",
    "toast.on_click",
    "tooltip.wrap",
];

/// The file and line of the Lua calling `ranma.profile`: a chunk loaded
/// from a file is named `@path` (init.lua, plugins, `require`, `dofile`);
/// any other chunk keeps its own name.
fn profile_source(lua: &Lua) -> Option<(String, u32)> {
    lua.inspect_stack(1, |d| {
        let src = d.source().source?.into_owned();
        let line = d
            .current_line()
            .and_then(|l| u32::try_from(l).ok())
            .unwrap_or(0);
        Some((
            src.strip_prefix('@').map(str::to_string).unwrap_or(src),
            line,
        ))
    })
    .flatten()
}

fn install_api(
    lua: &Lua,
    config_dir: Option<&Path>,
    jobs: &crate::jobs::Jobs,
    user: &UserEvents,
    values: &Values,
    watchdog: &Watchdog,
) -> mlua::Result<()> {
    let ranma = lua.create_table()?;
    ranma.set("version", env!("CARGO_PKG_VERSION"))?;
    ranma.set(
        "has",
        lua.create_function(|_, name: String| Ok(CAPABILITIES.contains(&name.as_str())))?,
    )?;
    if let Some(dir) = config_dir {
        ranma.set("config_dir", dir.display().to_string())?;
    }
    {
        let watchdog = watchdog.clone();
        let config_dir = config_dir.map(Path::to_path_buf);
        ranma.set(
            "packadd",
            lua.create_function(move |lua, dir: String| {
                packadd(lua, &watchdog, config_dir.as_deref(), &dir)
            })?,
        )?;
    }

    ranma.set(
        "set",
        lua.create_function(|lua, value: Value| {
            let table = match lua.from_value::<toml::Value>(value) {
                Ok(toml::Value::Table(t)) => t,
                Ok(other) => {
                    return Err(rt_err(format!(
                        "ranma.set: takes a table of settings, not {}",
                        other.type_str()
                    )));
                }
                Err(e) => return Err(rt_err(format!("ranma.set: {e}"))),
            };
            let who = crate::renames::lua_where(lua, "ranma.set");
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            apply_set(&mut b, table, &who).map_err(rt_err)
        })?,
    )?;

    ranma.set(
        "bind",
        lua.create_function(
            |lua, (keys, action, opts): (String, Value, Option<Table>)| {
                // `mode = "copy"`: a key of copy mode's own (card c426),
                // in a table of its own; the rest of the options as ever.
                let (copy, opts) = copy_mode_opt(lua, "ranma.bind", &keys, opts)?;
                if copy && keys.split_whitespace().count() > 1 {
                    return Err(rt_err(format!(
                        "ranma.bind(\"{keys}\"): copy mode's keys are one key each, not a folder's"
                    )));
                }
                let (path, bind, global) =
                    parse_bind(lua, &keys, action, opts.as_ref(), "ranma.bind", !copy)?;
                if copy {
                    let [chord] = path.as_slice() else {
                        return Err(rt_err(format!(
                            "ranma.bind(\"{keys}\"): copy mode's keys are one key each, not a folder's"
                        )));
                    };
                    if matches!(bind.action, BindAction::Folder(_)) {
                        return Err(rt_err(format!(
                            "ranma.bind(\"{keys}\"): copy mode has no folders"
                        )));
                    }
                    lua.app_data_mut::<Builder>()
                        .ok_or_else(loading_only)?
                        .copy_binds
                        .insert(*chord, bind);
                    return Ok(());
                }
                let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
                if let Some(g) = &bind.group
                    && !b.group_order.contains(g)
                {
                    b.group_order.push(g.clone());
                }
                // A key that stops being a folder takes the keys recorded
                // behind it so far with it: rebinding a default folder's key
                // must not leave its keys pointing into nothing.
                if !global && !matches!(bind.action, BindAction::Folder(_)) {
                    b.forget_behind(&path);
                }
                if path.len() > 1 {
                    // Put in its folder once the file is done: the folder
                    // may be declared after its keys.
                    b.nested.push((keys, path, Some(bind)));
                    return Ok(());
                }
                drop(b);
                let chord = path[0];
                if global
                    && chord
                        == lua
                            .app_data_ref::<Builder>()
                            .ok_or_else(loading_only)?
                            .settings
                            .leader
                {
                    return Err(rt_err(format!(
                        "ranma.bind(\"{keys}\"): the leader cannot also be a global bind"
                    )));
                }
                let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
                if global {
                    b.global_binds.insert(chord, bind);
                } else {
                    b.binds.insert(chord, bind);
                }
                Ok(())
            },
        )?,
    )?;

    ranma.set(
        "mode",
        lua.create_function(|lua, (name, def): (String, Table)| {
            let who = format!("ranma.mode(\"{name}\")");
            if name.is_empty() || name.contains(char::is_whitespace) {
                return Err(rt_err(format!("{who}: a mode's name is one word")));
            }
            let mut mode = UserMode {
                label: name.to_uppercase(),
                binds: HashMap::new(),
                sticky: true,
                hint: None,
                hint_at: None,
                cursor: None,
                pass: ModePass::None,
                on_enter: None,
                on_exit: None,
            };
            for pair in def.pairs::<String, Value>() {
                let (k, v) = pair?;
                match (k.as_str(), v) {
                    ("label", Value::String(s)) => mode.label = s.to_str()?.to_string(),
                    ("sticky", Value::Boolean(b)) => mode.sticky = b,
                    // As `wm_mode.hint`, but true follows that setting rather
                    // than restoring the default pause.
                    ("hint", Value::Boolean(b)) => mode.hint = (!b).then_some(None),
                    ("hint_at", Value::String(v)) => {
                        let v = v.to_str()?.to_string();
                        mode.hint_at = Some(HintAt::parse(&v).ok_or_else(|| {
                            rt_err(format!(
                                "{who}: hint_at must be one of {}, not `{v}`",
                                HintAt::NAMES.join(", ")
                            ))
                        })?);
                    }
                    ("cursor", Value::String(v)) => {
                        use alacritty_terminal::vte::ansi::CursorShape;
                        mode.cursor = Some(match &*v.to_str()? {
                            "block" => CursorShape::Block,
                            "bar" => CursorShape::Beam,
                            "underline" => CursorShape::Underline,
                            other => {
                                return Err(rt_err(format!(
                                    "{who}: cursor must be one of block, bar, underline, not `{other}`"
                                )));
                            }
                        });
                    }
                    ("pass", Value::Boolean(b)) => {
                        mode.pass = if b { ModePass::All } else { ModePass::None }
                    }
                    ("pass", Value::String(v)) => {
                        mode.pass = match &*v.to_str()? {
                            "modified" => ModePass::Modified,
                            other => {
                                return Err(rt_err(format!(
                                    "{who}: pass must be true, false or \"modified\", not `{other}`"
                                )));
                            }
                        };
                    }
                    ("hint", v @ (Value::Integer(_) | Value::Number(_))) => {
                        let secs = match v {
                            Value::Integer(i) => i as f64,
                            Value::Number(n) => n,
                            _ => unreachable!(),
                        };
                        if !(0.0..=10.0).contains(&secs) {
                            return Err(rt_err(format!(
                                "{who}: hint must be true, false or seconds from 0 to 10, not {secs}"
                            )));
                        }
                        mode.hint = Some(Some(std::time::Duration::from_secs_f64(secs)));
                    }
                    ("on_enter", Value::Function(f)) => {
                        mode.on_enter = Some(Rc::new(lua.create_registry_value(f)?))
                    }
                    ("on_exit", Value::Function(f)) => {
                        mode.on_exit = Some(Rc::new(lua.create_registry_value(f)?))
                    }
                    ("binds", Value::Table(t)) => {
                        for pair in t.pairs::<String, Value>() {
                            let (keys, v) = pair?;
                            // A key's value is its action, or a table with the
                            // action first and the bind's options after it.
                            let (action, opts) = match v {
                                Value::Table(t) => (t.get::<Value>(1)?, Some(t)),
                                other => (other, None),
                            };
                            if let Some(t) = &opts {
                                t.raw_remove(1)?;
                            }
                            let (path, bind, global) =
                                parse_bind(lua, &keys, action, opts.as_ref(), &who, false)?;
                            debug_assert!(!global && path.len() == 1);
                            mode.binds.insert(path[0], bind);
                        }
                    }
                    (k @ ("label" | "sticky" | "hint" | "hint_at" | "cursor" | "pass" | "on_enter" | "on_exit" | "binds"), other) => {
                        return Err(rt_err(format!(
                            "{who}: `{k}` cannot be {}",
                            other.type_name()
                        )));
                    }
                    (k, _) => {
                        return Err(rt_err(format!(
                            "{who}: unknown key `{k}` (expected binds, label, sticky, hint, hint_at, cursor, pass, on_enter, on_exit)"
                        )));
                    }
                }
            }
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            b.modes.insert(name, mode);
            Ok(())
        })?,
    )?;

    ranma.set(
        "command",
        lua.create_function(
            |lua, (name, func, opts): (String, Function, Option<Table>)| {
                let who = format!("ranma.command(\"{name}\")");
                let ok = !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
                if !ok {
                    return Err(rt_err(format!(
                        "{who}: a command's name is letters, digits, _ - and ."
                    )));
                }
                if crate::action::CATALOGUE.iter().any(|(n, _)| *n == name) {
                    return Err(rt_err(format!(
                        "{who}: `{name}` is a built-in action already"
                    )));
                }
                let mut cmd = UserCommand {
                    func: Rc::new(lua.create_registry_value(func)?),
                    desc: None,
                    args: None,
                    complete: None,
                };
                if let Some(t) = opts {
                    for pair in t.pairs::<String, Value>() {
                        let (k, v) = pair?;
                        match (k.as_str(), v) {
                            ("desc", Value::String(s)) => cmd.desc = Some(s.to_str()?.to_string()),
                            ("args", Value::String(s)) => cmd.args = Some(s.to_str()?.to_string()),
                            ("complete", v @ (Value::Function(_) | Value::Table(_))) => {
                                cmd.complete = Some(Rc::new(lua.create_registry_value(v)?))
                            }
                            (k @ ("desc" | "args" | "complete"), other) => {
                                return Err(rt_err(format!(
                                    "{who}: `{k}` cannot be {}",
                                    other.type_name()
                                )));
                            }
                            (k, _) => {
                                return Err(rt_err(format!(
                                    "{who}: unknown option `{k}` (expected desc, args, complete)"
                                )));
                            }
                        }
                    }
                }
                let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
                b.commands.insert(name, cmd);
                Ok(())
            },
        )?,
    )?;

    ranma.set(
        "unbind",
        lua.create_function(|lua, (keys, opts): (String, Option<Table>)| {
            let (copy, _) = copy_mode_opt(lua, "ranma.unbind", &keys, opts)?;
            if copy {
                let chord: Chord = keys
                    .trim()
                    .parse()
                    .map_err(|e| rt_err(format!("ranma.unbind: key `{keys}`: {e}")))?;
                lua.app_data_mut::<Builder>()
                    .ok_or_else(loading_only)?
                    .copy_binds
                    .remove(&chord);
                return Ok(());
            }
            let path: Vec<Chord> = keys
                .split_whitespace()
                .map(|k| {
                    k.parse()
                        .map_err(|e| rt_err(format!("ranma.unbind: key `{keys}`: {e}")))
                })
                .collect::<mlua::Result<_>>()?;
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            b.forget_behind(&path);
            match path.as_slice() {
                [] => return Err(rt_err("ranma.unbind: no key given")),
                [chord] => {
                    b.binds.remove(chord);
                    b.global_binds.remove(chord);
                }
                _ => b.nested.push((keys, path, None)),
            }
            Ok(())
        })?,
    )?;

    ranma.set(
        "unbind_all",
        lua.create_function(|lua, opts: Option<Table>| {
            let (copy, _) = copy_mode_opt(lua, "ranma.unbind_all", "", opts)?;
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            if copy {
                b.copy_binds.clear();
                return Ok(());
            }
            b.binds.clear();
            b.global_binds.clear();
            b.nested.clear();
            Ok(())
        })?,
    )?;

    ranma.set(
        "on",
        lua.create_function(|lua, (event, f): (String, Function)| {
            // A plugin's own event: whatever name it likes, after `user:`.
            if let Some(name) = event.strip_prefix("user:") {
                if name.is_empty() {
                    return Err(rt_err("ranma.on: `user:` needs a name after it"));
                }
                let key = Rc::new(lua.create_registry_value(f)?);
                lua.app_data_mut::<Builder>()
                    .ok_or_else(loading_only)?
                    .user_hooks
                    .entry(name.to_string())
                    .or_default()
                    .push(key);
                return Ok(());
            }
            let ev: Event = event.parse().map_err(|e| {
                rt_err(format!(
                    "ranma.on: {e} (a plugin's own event is named `user:<name>`)"
                ))
            })?;
            let key = Rc::new(lua.create_registry_value(f)?);
            lua.app_data_mut::<Builder>()
                .ok_or_else(loading_only)?
                .hooks
                .entry(ev)
                .or_default()
                .push(key);
            Ok(())
        })?,
    )?;

    ranma.set(
        "bar",
        lua.create_function(|lua, value: Value| {
            normalize_bar(lua, "ranma.bar", &value)?;
            let patch: BarPatch = lua
                .from_value(value)
                .map_err(|e| rt_err(bar_error("ranma.bar", &e.to_string())))?;
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            apply_bar(&mut b.bar, patch);
            Ok(())
        })?,
    )?;

    ranma.set(
        "titlebar",
        lua.create_function(|lua, value: Value| {
            normalize_titlebar(lua, "ranma.titlebar", &value)?;
            let patch: TitlebarPatch = lua
                .from_value(value)
                .map_err(|e| rt_err(format!("ranma.titlebar: {e}")))?;
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            apply_titlebar(&mut b.titlebar, patch);
            Ok(())
        })?,
    )?;

    ranma.set(
        "hint_pattern",
        lua.create_function(|lua, (pattern, opts): (String, Option<Table>)| {
            let who = format!("ranma.hint_pattern(\"{pattern}\")");
            let regex = regex::Regex::new(&pattern)
                .map_err(|e| rt_err(format!("{who}: {e}")))?;
            let mut action = HintAction::Copy;
            if let Some(t) = opts {
                for pair in t.pairs::<String, Value>() {
                    let (k, v) = pair?;
                    action = match (k.as_str(), v) {
                        ("action", Value::String(s)) => match s.to_str()?.as_ref() {
                            "copy" => HintAction::Copy,
                            "open" => HintAction::Open,
                            "paste" => HintAction::Paste,
                            other => {
                                return Err(rt_err(format!(
                                    "{who}: action = \"{other}\" (expected \"copy\", \"open\", \"paste\" or a function)"
                                )));
                            }
                        },
                        ("action", Value::Function(f)) => {
                            HintAction::Lua(Rc::new(lua.create_registry_value(f)?))
                        }
                        (k, _) => {
                            return Err(rt_err(format!(
                                "{who}: unknown option `{k}` (expected action)"
                            )));
                        }
                    };
                }
            }
            lua.app_data_mut::<Builder>()
                .ok_or_else(loading_only)?
                .hint_patterns
                .push(HintPattern { regex, action });
            Ok(())
        })?,
    )?;

    ranma.set(
        "badge_owner",
        lua.create_function(|lua, name: String| {
            let who = format!("ranma.badge_owner(\"{name}\")");
            if name.is_empty() || name.chars().any(char::is_whitespace) {
                return Err(rt_err(format!(
                    "{who}: an owner is one word, the name its plugin passes to pane:badge"
                )));
            }
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            // A plugin sourced again (a profile's setup) declares again: no error.
            if !b.badge_owners.contains(&name) {
                b.badge_owners.push(name);
            }
            Ok(())
        })?,
    )?;

    ranma.set(
        "title_piece",
        lua.create_function(|lua, (name, opts): (String, Table)| {
            let def = parse_title_piece(lua, &name, &opts)?;
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            b.title_pieces.insert(name, def);
            Ok(())
        })?,
    )?;

    let theme_dirs = theme::theme_dirs(config_dir);
    ranma.set(
        "profile",
        lua.create_function(move |lua, (name, value): (String, Value)| {
            let who = format!("ranma.profile(\"{name}\")");
            // `setup` is a function, which neither the strict parse nor the
            // copy kept for ranma.profiles() can hold: taken out first, from
            // a shallow copy, so the caller's table is left as it was.
            let mut setup = None;
            let value = match value {
                Value::Table(t) => {
                    let copy = lua.create_table()?;
                    for pair in t.pairs::<Value, Value>() {
                        let (k, v) = pair?;
                        copy.raw_set(k, v)?;
                    }
                    match copy.raw_get::<Value>("setup")? {
                        Value::Nil => {}
                        Value::Function(f) => {
                            setup = Some(Rc::new(lua.create_registry_value(f)?));
                            copy.raw_set("setup", Value::Nil)?;
                        }
                        other => {
                            return Err(rt_err(format!(
                                "{who}: setup must be a function (got {})",
                                other.type_name()
                            )));
                        }
                    }
                    Value::Table(copy)
                }
                v => v,
            };
            if let Value::Table(t) = &value {
                normalize_titlebar(
                    lua,
                    &format!("{who} titlebar"),
                    &t.get::<Value>("titlebar")?,
                )?;
                normalize_bar(lua, &format!("{who} bar"), &t.get::<Value>("bar")?)?;
            }
            // Kept as declared (normalized above) for ranma.profiles(). Read
            // before the strict parse below takes the value; a value that
            // does not convert fails that parse anyway, with its message.
            let declared: serde_json::Value = lua
                .from_value(value.clone())
                .unwrap_or(serde_json::Value::Null);
            let source = profile_source(lua);
            let mut def: Profile = lua.from_value(value).map_err(|e| {
                let e = e.to_string();
                // Its `bar` refused a key: the theme's, perhaps.
                if e.contains("`center_min`") {
                    return rt_err(bar_error(&format!("{who} bar"), &e));
                }
                rt_err(format!(
                    "{who}: {e} (a profile takes set, bar, titlebar, toolbars, theme and setup)"
                ))
            })?;
            if def.set.theme.is_some() {
                return Err(rt_err(format!(
                    "{who}: a profile's set cannot name the theme; use theme = {{ base = \"name\" }}, or ranma.set in its setup"
                )));
            }
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            // Checked now, against what init.lua has set so far, so a bad value
            // is an error at load and not when the profile is first used.
            let mut probe = b.settings.clone();
            apply_settings(&mut probe, def.set.clone(), &format!("{who} set")).map_err(rt_err)?;
            // The theme keys, checked here too and not only once the whole
            // configuration has run: an error at the call is the caller's to
            // catch (profiles.ranma loads each file under pcall), where one at
            // the end takes the whole configuration with it. Over the named
            // base, or the built-in theme, since the one in use is not known
            // until init.lua has run.
            if let Some(t) = &def.theme {
                let mut t = t.clone();
                let base = match t.remove("base") {
                    None => "default".to_string(),
                    Some(toml::Value::String(b)) => b,
                    Some(v) => {
                        return Err(rt_err(format!(
                            "{who}: theme.base must be a theme's name, not {}",
                            v.type_str()
                        )));
                    }
                };
                theme::load_over(&base, &theme_dirs, Some(&t))
                    .map_err(|e| rt_err(format!("{who}: theme: {e:#}")))?;
            }
            def.declared = declared;
            def.source = source;
            def.setup = setup;
            // A second declaration of a name replaces the first, as a later
            // ranma.set does: plugins load before init.lua, so the user's
            // word is final, and ranma.profiles() says whose won.
            b.profiles.insert(name, def);
            Ok(())
        })?,
    )?;

    ranma.set(
        "toolbar",
        lua.create_function(|lua, (name, def): (String, Table)| {
            let (def, show) = parse_toolbar(lua, &name, &def)?;
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            b.toolbars.retain(|(n, _)| *n != name);
            b.toolbars_shown.retain(|n| *n != name);
            if show {
                b.toolbars_shown.push(name.clone());
            }
            b.toolbars.push((name, def));
            Ok(())
        })?,
    )?;

    ranma.set(
        "use_profile",
        lua.create_function(|lua, name: Option<String>| {
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err("ranma.use_profile only works inside binds and hooks, not at config load")
            })?;
            rt.ops.push(Op::Action(Action::Profile(name)));
            Ok(())
        })?,
    )?;

    ranma.set(
        "module",
        lua.create_function(|lua, (name, opts): (String, Table)| {
            crate::renames::lua_table(
                crate::renames::Kind::ModuleOption,
                &opts,
                &crate::renames::lua_where(lua, &format!("ranma.module(\"{name}\")")),
            )?;
            let mut keys = Vec::new();
            for pair in opts.pairs::<String, Value>() {
                keys.push(pair?.0);
            }
            // A rule, not a pill: its colour is the theme's separator's, and
            // it goes with its neighbours, never alone (card c499). So it
            // takes its text and nothing else.
            if name == crate::bar::RULE {
                if let Some(k) = keys.iter().find(|k| k.as_str() != "text") {
                    return Err(rt_err(format!(
                        "ranma.module(\"separator\"): `separator` is built in and takes only text; `{k}` is not one"
                    )));
                }
                let text = match opts.get::<Value>("text")? {
                    Value::Nil => None,
                    Value::String(s) => Some(s.to_str()?.to_string()),
                    other => {
                        return Err(rt_err(format!(
                            "ranma.module(\"separator\"): text is a string, not {}",
                            other.type_name()
                        )));
                    }
                };
                if let Some(t) = &text
                    && (t.is_empty() || t.chars().any(char::is_control))
                {
                    return Err(rt_err(
                        "ranma.module(\"separator\"): text is one cell or more, with no control characters",
                    ));
                }
                if let Some(t) = text {
                    lua.app_data_mut::<Builder>()
                        .ok_or_else(loading_only)?
                        .separator_text = Some(t);
                }
                return Ok(());
            }
            // Any module's ground: the role it stands on, as a pill of its
            // own (card c445), and the role it takes under the pointer
            // (c446). Checked against the theme once it is read.
            if let Some(style) = opts.get::<Option<String>>("style")? {
                lua.app_data_mut::<Builder>()
                    .ok_or_else(loading_only)?
                    .module_styles
                    .insert(name.clone(), style);
            }
            if let Some(style) = opts.get::<Option<String>>("hover_style")? {
                lua.app_data_mut::<Builder>()
                    .ok_or_else(loading_only)?
                    .module_hover_styles
                    .insert(name.clone(), style);
            }
            keys.retain(|k| k != "hover_style");
            // What it is on a rail, for any module (card c525).
            if keys.iter().any(|k| RAIL_KEYS.contains(&k.as_str()) || k == "render" || k == "exec")
            {
                let who = format!("ranma.module(\"{name}\")");
                let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
                // A module written anew does not keep rows drawn for the old
                // one's text: your own `datetime` over the default's.
                let anew = keys.iter().any(|k| k == "render" || k == "exec")
                    && b.modules.contains_key(&name);
                let mut at = b.module_rails.remove(&name).unwrap_or_default();
                if anew {
                    at.format = None;
                    if matches!(at.form, Some(RailForm::Draw(_))) {
                        at.form = None;
                    }
                }
                drop(b);
                at.take(lua, &who, &opts)?;
                if matches!(at.form, Some(RailForm::Draw(_)))
                    && BUILTIN_MODULES.contains(&name.as_str())
                {
                    return Err(rt_err(format!(
                        "{who}: `{name}` is built in and draws its own rail: rail is \"stack\", \"value\", \"icon\" or \"hide\""
                    )));
                }
                lua.app_data_mut::<Builder>()
                    .ok_or_else(loading_only)?
                    .module_rails
                    .insert(name.clone(), at);
                keys.retain(|k| !RAIL_KEYS.contains(&k.as_str()));
            }
            // How it fits a narrow bar, for any module (card c447).
            {
                let who = format!("ranma.module(\"{name}\")");
                let fit = ModuleFit::parse(&who, &opts)?;
                let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
                if fit != ModuleFit::default() {
                    let at = b.module_fits.entry(name.clone()).or_default();
                    at.priority = fit.priority.or(at.priority);
                    at.min_width = fit.min_width.or(at.min_width);
                    at.max_width = fit.max_width.or(at.max_width);
                }
                if let (Some(lo), Some(hi)) = b
                    .module_fits
                    .get(&name)
                    .map_or((None, None), |f| (f.min_width, f.max_width))
                    && lo.fixed().zip(hi.fixed()).is_some_and(|(lo, hi)| lo > hi)
                {
                    return Err(rt_err(format!(
                        "{who}: min_width is wider than max_width"
                    )));
                }
            }
            keys.retain(|k| !["priority", "min_width", "max_width"].contains(&k.as_str()));
            if BUILTIN_MODULES.contains(&name.as_str()) {
                // Built-ins are configured, not replaced: their only knobs are listed
                // here, so a typo is an error instead of a silently ignored option.
                let allowed: &[&str] = match name.as_str() {
                    "workspaces" => &["show", "label", "nested", "nested_format", "style"],
                    "title" => &["nested", "style"],
                    _ => &["style"],
                };
                if let Some(k) = keys.iter().find(|k| !allowed.contains(&k.as_str())) {
                    return Err(rt_err(format!(
                        "ranma.module(\"{name}\"): `{name}` is built in and takes only {}, hover_style, priority, min_width, max_width; `{k}` is not one",
                        allowed.join(", ")
                    )));
                }
                if name == "workspaces"
                    && let Some(show) = opts.get::<Option<Value>>("show")?
                {
                    // How many always show: "occupied" none, "all" 1-10, or a
                    // number of them (card c446).
                    let shown = match &show {
                        Value::String(s) if s.to_str()? == "all" => 10,
                        Value::String(s) if s.to_str()? == "occupied" => 0,
                        Value::Integer(n) if (1..=99).contains(n) => *n as u8,
                        other => {
                            return Err(rt_err(format!(
                                "ranma.module(\"workspaces\"): show = {} (expected \"all\", \"occupied\" or a number 1-99)",
                                match other {
                                    Value::String(s) => format!("\"{}\"", s.to_string_lossy()),
                                    v => format!("{v:?}"),
                                }
                            )));
                        }
                    };
                    lua.app_data_mut::<Builder>()
                        .ok_or_else(loading_only)?
                        .workspaces_shown = shown;
                }
                if name == "workspaces"
                    && let Some(label) = opts.get::<Option<String>>("label")?
                {
                    let numbers_only = match label.as_str() {
                        "program" => false,
                        "number" => true,
                        other => {
                            return Err(rt_err(format!(
                                "ranma.module(\"workspaces\"): label = \"{other}\" (expected \"program\" or \"number\")"
                            )));
                        }
                    };
                    lua.app_data_mut::<Builder>()
                        .ok_or_else(loading_only)?
                        .workspaces_numbers_only = numbers_only;
                }
                if name == "workspaces"
                    && let Some(f) = opts.get::<Option<String>>("nested_format")?
                {
                    let theme = match f.as_str() {
                        "names" => false,
                        "theme" => true,
                        other => {
                            return Err(rt_err(format!(
                                "ranma.module(\"workspaces\"): nested_format = \"{other}\" (expected \"names\" or \"theme\")"
                            )));
                        }
                    };
                    lua.app_data_mut::<Builder>()
                        .ok_or_else(loading_only)?
                        .workspaces_nested_theme = theme;
                }
                if name == "workspaces"
                    && let Some(nested) = opts.get::<Option<String>>("nested")?
                {
                    let n = match nested.as_str() {
                        "focused" => NestedWorkspaces::Focused,
                        "all" => NestedWorkspaces::All,
                        "off" => NestedWorkspaces::Off,
                        other => {
                            return Err(rt_err(format!(
                                "ranma.module(\"workspaces\"): nested = \"{other}\" (expected \"focused\", \"all\" or \"off\")"
                            )));
                        }
                    };
                    lua.app_data_mut::<Builder>()
                        .ok_or_else(loading_only)?
                        .workspaces_nested = n;
                }
                if name == "title"
                    && let Some(nested) = opts.get::<Option<String>>("nested")?
                {
                    let show = match nested.as_str() {
                        "show" => true,
                        "hide" => false,
                        other => {
                            return Err(rt_err(format!(
                                "ranma.module(\"title\"): nested = \"{other}\" (expected \"hide\" or \"show\")"
                            )));
                        }
                    };
                    lua.app_data_mut::<Builder>()
                        .ok_or_else(loading_only)?
                        .title_nested = show;
                }
                return Ok(());
            }
            if SYSTEM_MODULES.iter().any(|(n, _)| *n == name) {
                if let Some(k) = keys
                    .iter()
                    .find(|k| !["interval", "format", "nested", "style"].contains(&k.as_str()))
                {
                    return Err(rt_err(format!(
                        "ranma.module(\"{name}\"): `{name}` is built in and takes only interval, format, nested, style, hover_style, priority, min_width, max_width, icon, rail, rail_format, tooltip, click_hint; `{k}` is not one"
                    )));
                }
                let interval = opts.get::<Option<f64>>("interval")?;
                if let Some(secs) = interval.filter(|s| *s <= 0.0) {
                    return Err(rt_err(format!(
                        "ranma.module(\"{name}\"): interval must be positive, not {secs}"
                    )));
                }
                let nested = ModuleNested::parse(&name, &opts)?;
                let def = system_module(&name, interval, opts.get("format")?, nested)
                    .expect("listed above");
                lua.app_data_mut::<Builder>()
                    .ok_or_else(loading_only)?
                    .modules
                    .insert(name, def);
                return Ok(());
            }
            if let Some(k) = keys
                .iter()
                .find(|k| {
                    ![
                        "render", "exec", "format", "fields", "interval", "on_click", "nested",
                        "style", "timeout", "priority", "min_width", "max_width",
                    ]
                    .contains(&k.as_str())
                })
            {
                return Err(rt_err(format!(
                    "ranma.module(\"{name}\"): unknown option `{k}` (expected render, exec, fields, format, interval, timeout, on_click, nested, style, hover_style, priority, min_width, max_width, icon, rail, rail_format, tooltip, click_hint)"
                )));
            }
            // Neither render nor exec: options for a module defined
            // elsewhere, a plugin's above all, checked once the whole load is
            // done, so the order of the two calls does not matter (c515).
            let defines = keys.iter().any(|k| {
                ["render", "exec", "fields", "interval", "on_click", "nested", "timeout"]
                    .contains(&k.as_str())
            });
            if !defines {
                let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
                if let Some(fmt) = opts.get::<Option<String>>("format")? {
                    b.module_formats.insert(name.clone(), fmt);
                }
                b.module_options_only.push(name);
                return Ok(());
            }
            let nested = ModuleNested::parse(&name, &opts)?;
            let on_click = match opts.get::<Option<Function>>("on_click")? {
                Some(f) => Some(Rc::new(lua.create_registry_value(f)?)),
                None => None,
            };
            let interval = match opts.get::<Option<f64>>("interval")? {
                Some(secs) if secs > 0.0 => Some(std::time::Duration::from_secs_f64(secs)),
                Some(secs) => {
                    return Err(rt_err(format!(
                        "ranma.module(\"{name}\"): interval must be positive, not {secs}"
                    )));
                }
                None => None,
            };
            let render: Option<Function> = opts.get("render")?;
            let exec: Option<String> = opts.get("exec")?;
            let format: Option<String> = opts.get("format")?;
            let fields: Option<Vec<String>> = opts.get("fields")?;
            let timeout: Option<f64> = opts.get("timeout")?;
            if let Some(t) = timeout
                && !(0.1..=600.0).contains(&t)
            {
                return Err(rt_err(format!(
                    "ranma.module(\"{name}\"): timeout must be 0.1 to 600 seconds, not {t}"
                )));
            }
            if timeout.is_some() && exec.is_none() {
                return Err(rt_err(format!(
                    "ranma.module(\"{name}\"): timeout is an exec module's: a command run past it is killed"
                )));
            }
            let who = format!("ranma.module(\"{name}\")");
            let kind = match (render, exec) {
                (Some(f), None) => {
                    let fields = match (fields, format) {
                        (None, None) => None,
                        (None, Some(_)) => {
                            return Err(rt_err(format!(
                                "{who}: a render module's format shows its fields: declare them (fields = {{ \"down\", \"up\" }}) and return them from render"
                            )));
                        }
                        (Some(_), None) => {
                            return Err(rt_err(format!(
                                "{who}: fields need a default format that shows them (format = \"{{down}} {{up}}\")"
                            )));
                        }
                        (Some(names), Some(fmt)) => {
                            if names.is_empty() {
                                return Err(rt_err(format!("{who}: fields is empty")));
                            }
                            if let Some(n) = names.iter().find(|n| {
                                n.is_empty()
                                    || n.as_str() == "style"
                                    || n.as_str() == "text"
                                    || !n.chars().all(|c| c.is_alphanumeric() || c == '_')
                            }) {
                                return Err(rt_err(format!(
                                    "{who}: field `{n}` (a field is a word of letters, digits and _, and not `style` or `text`, which a render returns as before)"
                                )));
                            }
                            let mut f = ModuleFields {
                                names,
                                format: theme::Format::parse("").expect("empty"),
                            };
                            f.format = f.format(&who, &fmt).map_err(rt_err)?;
                            Some(f)
                        }
                    };
                    ModuleKind::Lua {
                        render: Rc::new(lua.create_registry_value(f)?),
                        fields,
                    }
                }
                (None, Some(_)) if fields.is_some() => {
                    return Err(rt_err(format!(
                        "{who}: fields are a render module's; an exec module shows its output line through format's %s"
                    )));
                }
                (None, Some(command)) => {
                    if interval.is_none() {
                        return Err(rt_err(format!(
                            "ranma.module(\"{name}\"): an exec module needs an interval"
                        )));
                    }
                    ModuleKind::Exec {
                        command,
                        format,
                        timeout: timeout
                            .map(std::time::Duration::from_secs_f64)
                            .unwrap_or(crate::bar::EXEC_TIMEOUT),
                    }
                }
                _ => {
                    return Err(rt_err(format!(
                        "{who}: give exactly one of render or exec (or neither, to set options on a module a plugin defines)"
                    )));
                }
            };
            lua.app_data_mut::<Builder>()
                .ok_or_else(loading_only)?
                .modules
                .insert(
                    name,
                    ModuleDef {
                        interval,
                        kind,
                        on_click,
                        nested,
                    },
                );
            Ok(())
        })?,
    )?;

    ranma.set(
        "session",
        lua.create_function(|lua, (name, opts): (String, Table)| {
            for pair in opts.pairs::<String, Value>() {
                let (k, _) = pair?;
                if k != "accent" {
                    return Err(rt_err(format!(
                        "ranma.session(\"{name}\"): unknown option `{k}` (expected accent)"
                    )));
                }
            }
            let accent: Option<String> = opts.get("accent")?;
            let b = lua.app_data_mut::<Builder>();
            let mut b = b.ok_or_else(loading_only)?;
            match accent {
                Some(a) => {
                    let c = a
                        .parse::<theme::Color>()
                        .map_err(|e| rt_err(format!("ranma.session(\"{name}\"): accent: {e}")))?;
                    b.session_accents.insert(name, c);
                }
                None => {
                    b.session_accents.remove(&name);
                }
            }
            Ok(())
        })?,
    )?;

    ranma.set(
        "layout",
        lua.create_function(|lua, (name, def): (String, Table)| {
            let who = format!("ranma.layout(\"{name}\")");
            if !crate::layouts::valid_name(&name) {
                return Err(rt_err(format!(
                    "{who}: a layout name has no slashes or spaces"
                )));
            }
            let spec = crate::layouts::Spec::from_lua(&def, &who)
                .and_then(|s| s.check().map(|()| s).map_err(|e| format!("{who}: {e}")))
                .map_err(rt_err)?;
            lua.app_data_mut::<Builder>()
                .ok_or_else(loading_only)?
                .layouts
                .insert(name, spec);
            Ok(())
        })?,
    )?;

    ranma.set(
        "mouse",
        lua.create_function(|lua, (spec, action): (String, Value)| {
            let spec: crate::mouse::Spec = spec
                .parse()
                .map_err(|e: String| rt_err(format!("ranma.mouse: {e}")))?;
            let action = match action {
                Value::String(s) => {
                    let s = s.to_str()?.to_string();
                    BindAction::Builtin(
                        s.parse::<Action>()
                            .map_err(|e| rt_err(format!("ranma.mouse: `{s}`: {e}")))?,
                    )
                }
                Value::Function(f) => BindAction::Lua(Rc::new(lua.create_registry_value(f)?)),
                other => {
                    return Err(rt_err(format!(
                        "ranma.mouse: the action is an action's name or a function, not a {}",
                        other.type_name()
                    )));
                }
            };
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            b.mouse_binds.retain(|(s, _)| *s != spec);
            b.mouse_binds.push((spec, action));
            Ok(())
        })?,
    )?;

    ranma.set(
        "placement",
        lua.create_function(|lua, (name, f): (String, mlua::Function)| {
            crate::placement::valid_name(&name)
                .map_err(|e| rt_err(format!("ranma.placement: {e}")))?;
            let key = std::rc::Rc::new(lua.create_registry_value(f)?);
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            let id = crate::placement::declare(&name);
            b.placements.retain(|(i, _)| *i != id);
            b.placements.push((id, key));
            Ok(())
        })?,
    )?;

    ranma.set(
        "rule",
        lua.create_function(|lua, value: Value| {
            let spec: RuleSpec = lua
                .from_value(value)
                .map_err(|e| rt_err(format!("ranma.rule: {e}")))?;
            let late = spec.program.is_some() || spec.cwd.is_some() || spec.host.is_some();
            if spec.command.is_none() && spec.title.is_none() && !late {
                return Err(rt_err(
                    "ranma.rule: give command, title, program, cwd or host to match on",
                ));
            }
            if spec.command.is_some() && late {
                return Err(rt_err(
                    "ranma.rule: command is matched as a pane opens, program, cwd and host once it runs: give one or the other",
                ));
            }
            let badge = match spec.badge.as_deref() {
                None => None,
                Some([glyph, rest @ ..]) if rest.len() <= 2 => {
                    let word = rest.first().cloned().unwrap_or_default();
                    let role = match rest.get(1) {
                        None => crate::screen::Role::Normal,
                        Some(r) => crate::screen::Role::parse(r).ok_or_else(|| {
                            rt_err(format!(
                                "ranma.rule: badge role `{r}` (expected normal, dim, accent, urgent)"
                            ))
                        })?,
                    };
                    let n = glyph.chars().count();
                    if !(1..=2).contains(&n) || word.chars().count() > 12 {
                        return Err(rt_err(
                            "ranma.rule: a badge is { glyph (1-2 characters), word (12 at most), role }",
                        ));
                    }
                    Some(crate::screen::Badge {
                        glyph: glyph.clone(),
                        word,
                        role,
                    })
                }
                Some(_) => {
                    return Err(rt_err(
                        "ranma.rule: a badge is { glyph, word, role }, the last two optional",
                    ));
                }
            };
            let size = match spec.size.as_deref() {
                None => None,
                Some([w, h]) if (10..=100).contains(w) && (10..=100).contains(h) => Some((*w, *h)),
                Some(other) => {
                    return Err(rt_err(format!(
                        "ranma.rule: size is {{ width%, height% }}, each 10-100, not {other:?}"
                    )));
                }
            };
            if spec.workspace == Some(0) {
                return Err(rt_err("ranma.rule: workspaces are numbered from 1"));
            }
            let float = spec.float.unwrap_or(size.is_some());
            if !float
                && size.is_none()
                && spec.workspace.is_none()
                && spec.name.is_none()
                && badge.is_none()
                && spec.group.is_none()
                && spec.style.is_none()
            {
                return Err(rt_err(
                    "ranma.rule: the rule does nothing (give float, size, workspace, name, badge, group or style)",
                ));
            }
            if spec.group.is_some() && float {
                return Err(rt_err(
                    "ranma.rule: a group is tiled; give group or float (or size), not both",
                ));
            }
            if let Some(t) = &spec.style {
                crate::theme::PaneLooks::from_table(t)
                    .map_err(|e| rt_err(format!("ranma.rule: style: {e}")))?;
            }
            if spec.group.as_deref().is_some_and(|g| g.trim().is_empty()) {
                return Err(rt_err("ranma.rule: group is a name"));
            }
            if spec.silent.is_some() && spec.workspace.is_none() {
                return Err(rt_err("ranma.rule: silent only applies with workspace"));
            }
            lua.app_data_mut::<Builder>()
                .ok_or_else(loading_only)?
                .rules
                .push(Rule {
                    command: spec.command,
                    title: spec.title,
                    float,
                    size,
                    workspace: spec.workspace,
                    silent: spec.silent.unwrap_or(false),
                    program: spec.program,
                    cwd: spec.cwd,
                    host: spec.host,
                    name: spec.name,
                    badge,
                    group: spec.group,
                    style: spec.style,
                });
            Ok(())
        })?,
    )?;

    // The runtime half: only meaningful while ranma is calling into Lua. During
    // config load there is no window manager to act on, so these refuse.
    // JSON for plugins that talk to command-line tools (`ai peers --json`,
    // `gh ... --json`): serde both ways, null as nil. mlua's default makes
    // null a sentinel, which is truthy: `if card.description then` would
    // take a null description for one.
    let json = lua.create_table()?;
    json.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let v: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| rt_err(format!("ranma.json.decode: {e}")))?;
            lua.to_value_with(
                &v,
                mlua::serde::SerializeOptions::new()
                    .serialize_none_to_null(false)
                    .serialize_unit_to_null(false),
            )
        })?,
    )?;
    json.set(
        "encode",
        lua.create_function(|lua, v: Value| {
            let j: serde_json::Value = lua
                .from_value(v)
                .map_err(|e| rt_err(format!("ranma.json.encode: {e}")))?;
            Ok(j.to_string())
        })?,
    )?;
    ranma.set("json", json)?;

    // Whether a module is on screen: placed in the bar, with a bar showing.
    // A module that fetches only while seen asks this instead of keeping an
    // interval just to find out.
    ranma.set(
        "module_shown",
        lua.create_function(|lua, name: String| {
            let rt = lua.app_data_ref::<Runtime>().ok_or_else(|| {
                rt_err("ranma.module_shown only works inside binds, hooks, modules and timers, not at config load")
            })?;
            Ok(rt.state.modules.contains(&name))
        })?,
    )?;
    // A module whose data arrives later (a spawn's on_exit) shows it at
    // once, instead of polling on an interval.
    ranma.set(
        "refresh_module",
        lua.create_function(|lua, name: String| {
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err("ranma.refresh_module only works inside binds, hooks, modules and timers, not at config load")
            })?;
            rt.ops.push(Op::RefreshModule(name));
            Ok(())
        })?,
    )?;
    ranma.set(
        "copy",
        lua.create_function(|lua, text: String| {
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err("ranma.copy only works inside binds, hooks, modules and timers, not at config load")
            })?;
            rt.ops.push(Op::Copy(text));
            Ok(())
        })?,
    )?;

    ranma.set(
        "open_here",
        lua.create_function(|lua, path: String| {
            if !path.starts_with('/') {
                return Err(rt_err(format!(
                    "ranma.open_here: takes an absolute path, not `{path}`"
                )));
            }
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err("ranma.open_here only works inside binds, hooks, modules and timers, not at config load")
            })?;
            rt.ops.push(Op::OpenHere(path));
            Ok(())
        })?,
    )?;

    ranma.set(
        "hold_reload",
        lua.create_function(|lua, name: String| {
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err("ranma.hold_reload only works inside binds, hooks, modules and timers, not at config load")
            })?;
            rt.ops.push(Op::HoldReload(name));
            Ok(())
        })?,
    )?;

    ranma.set(
        "release_reload",
        lua.create_function(|lua, name: String| {
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err("ranma.release_reload only works inside binds, hooks, modules and timers, not at config load")
            })?;
            rt.ops.push(Op::ReleaseReload(name));
            Ok(())
        })?,
    )?;

    ranma.set(
        "download_here",
        lua.create_function(|lua, path: String| {
            if !path.starts_with('/') {
                return Err(rt_err(format!(
                    "ranma.download_here: takes an absolute path, not `{path}`"
                )));
            }
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err("ranma.download_here only works inside binds, hooks, modules and timers, not at config load")
            })?;
            rt.ops.push(Op::DownloadHere(path));
            Ok(())
        })?,
    )?;

    ranma.set(
        "action",
        lua.create_function(|lua, spec: String| {
            let action: Action = spec
                .parse()
                .map_err(|e| rt_err(format!("ranma.action: {e}")))?;
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err(
                    "ranma.action only works inside binds, hooks and modules, not at config load",
                )
            })?;
            rt.ops.push(Op::Action(action));
            Ok(())
        })?,
    )?;

    ranma.set(
        "open",
        lua.create_function(|lua, t: Table| {
            let spec = open_spec(&t)?;
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err("ranma.open only works inside binds, hooks and modules, not at config load")
            })?;
            rt.ops.push(Op::Open(Box::new(spec)));
            Ok(())
        })?,
    )?;

    ranma.set(
        "notify",
        lua.create_function(|lua, msg: String| {
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err(
                    "ranma.notify only works inside binds, hooks and modules, not at config load",
                )
            })?;
            rt.notify = Some(msg);
            Ok(())
        })?,
    )?;

    ranma.set(
        "toast",
        lua.create_function(|lua, (text, opts): (String, Option<Table>)| {
            let mut urgent = false;
            let mut timeout = None;
            let mut on_click = None;
            let (mut icon, mut icon_style, mut detail) = (None, None, None);
            if let Some(t) = &opts {
                for pair in t.pairs::<String, Value>() {
                    let (k, v) = pair?;
                    match (k.as_str(), v) {
                        ("urgent", Value::Boolean(b)) => urgent = b,
                        ("timeout", Value::Integer(n)) if n > 0 => timeout = Some(n as f64),
                        ("timeout", Value::Number(n)) if n > 0.0 => timeout = Some(n),
                        ("on_click", Value::Function(f)) => {
                            on_click = Some(Rc::new(lua.create_registry_value(f)?));
                        }
                        ("icon", Value::String(v)) => icon = Some(v.to_str()?.to_string()),
                        ("icon_style", Value::String(v)) => {
                            icon_style = Some(v.to_str()?.to_string());
                        }
                        ("detail", Value::String(v)) => detail = Some(v.to_str()?.to_string()),
                        ("urgent" | "timeout" | "on_click" | "icon" | "icon_style" | "detail", other) => {
                            return Err(rt_err(format!(
                                "ranma.toast: bad `{k}` ({}); urgent is true/false, timeout positive seconds, on_click a function, icon, icon_style and detail strings",
                                other.type_name()
                            )));
                        }
                        _ => {
                            return Err(rt_err(format!(
                                "ranma.toast: unknown option `{k}` (expected urgent, timeout, on_click, icon, icon_style, detail)"
                            )));
                        }
                    }
                }
            }
            let mut rt = lua.app_data_mut::<Runtime>().ok_or_else(|| {
                rt_err("ranma.toast only works inside binds, hooks and modules, not at config load")
            })?;
            if icon_style.is_some() && icon.is_none() {
                return Err(rt_err(
                    "ranma.toast: icon_style without an icon has nothing to style",
                ));
            }
            rt.toasts.push(LuaToast {
                text,
                urgent,
                timeout,
                on_click,
                icon,
                icon_style,
                detail,
            });
            Ok(())
        })?,
    )?;

    ranma.set(
        "state",
        lua.create_function(|lua, ()| {
            let st = lua
                .app_data_ref::<Runtime>()
                .ok_or_else(|| {
                    rt_err("ranma.state only works inside binds, hooks and modules, not at config load")
                })?
                .state
                .clone();
            let t = lua.create_table()?;
            t.set("session", st.session)?;
            t.set("sessions", st.sessions)?;
            t.set("workspace", st.workspace)?;
            t.set("workspaces", st.workspaces)?;
            let names = lua.create_table()?;
            for (n, name) in st.names {
                names.set(n, name)?;
            }
            t.set("names", names)?;
            t.set("hidden", st.hidden)?;
            t.set("modules", st.modules)?;
            t.set("profile", st.profile)?;
            t.set("fullscreen", st.fullscreen)?;
            t.set("layout", st.layout)?;
            t.set("own_layout", st.own_layout)?;
            t.set("focused", st.focused)?;
            t.set("title", st.title)?;
            t.set("mode", st.mode)?;
            t.set("panes", st.panes)?;
            Ok(t)
        })?,
    )?;

    // Every declared profile, sorted by name: `{ name, active, source,
    // line, set, bar, ... }`, the fields as declared (normalized).
    ranma.set(
        "profiles",
        lua.create_function(|lua, ()| {
            let (entries, active) = {
                let rt = lua.app_data_ref::<Runtime>().ok_or_else(|| {
                    rt_err("ranma.profiles only works inside binds, hooks and modules, not at config load")
                })?;
                (rt.state.profiles.clone(), rt.state.profile.clone())
            };
            let out = lua.create_table()?;
            for (i, e) in entries.iter().enumerate() {
                let t = match lua.to_value(&e.declared)? {
                    Value::Table(t) => t,
                    _ => lua.create_table()?,
                };
                t.set("name", e.name.as_str())?;
                t.set("active", active.as_deref() == Some(e.name.as_str()))?;
                t.set("source", e.source.as_deref())?;
                t.set("line", e.line)?;
                t.set("reloads", e.reloads)?;
                out.set(i + 1, t)?;
            }
            Ok(out)
        })?,
    )?;

    // Every layout by name: `{ name, saved }`, init.lua's first, then the
    // saved ones it does not shadow (what `load_layout NAME` takes).
    ranma.set(
        "layouts",
        lua.create_function(|lua, ()| {
            let (declared, dir) = {
                let rt = lua.app_data_ref::<Runtime>().ok_or_else(|| {
                    rt_err("ranma.layouts only works inside binds, hooks and modules, not at config load")
                })?;
                (rt.state.layouts.clone(), rt.state.layouts_dir.clone())
            };
            let out = lua.create_table()?;
            let mut n = 0;
            for name in &declared {
                n += 1;
                let t = lua.create_table()?;
                t.set("name", name.as_str())?;
                t.set("saved", false)?;
                out.set(n, t)?;
            }
            for name in dir.as_deref().map(crate::layouts::saved).unwrap_or_default() {
                if declared.contains(&name) {
                    continue;
                }
                n += 1;
                let t = lua.create_table()?;
                t.set("name", name)?;
                t.set("saved", true)?;
                out.set(n, t)?;
            }
            Ok(out)
        })?,
    )?;

    ranma.set(
        "client",
        lua.create_function(|lua, ()| {
            let c = lua
                .app_data_ref::<Runtime>()
                .ok_or_else(|| {
                    rt_err("ranma.client only works inside binds, hooks and modules, not at config load")
                })?
                .state
                .client;
            let t = lua.create_table()?;
            c.fill(&t)?;
            Ok(t)
        })?,
    )?;

    crate::luapane::install(lua, &ranma)?;
    ranma.set(
        "option",
        lua.create_function(|lua, (key, spec): (String, Value)| {
            let spec = match lua.from_value::<toml::Value>(spec) {
                Ok(toml::Value::Table(t)) => t,
                _ => {
                    return Err(rt_err(format!(
                        "ranma.option(\"{key}\"): the second argument is a table: {{ type, default, ... }}"
                    )));
                }
            };
            let (opt, default) = crate::options::from_spec(&key, &spec).map_err(rt_err)?;
            let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
            let builtin_top = crate::options::get(&b.default_set, &opt.group).is_some()
                && !b.plugin_options.iter().any(|o| o.group == opt.group);
            if builtin_top || crate::options::GROUPS.iter().any(|(g, _)| *g == opt.group) {
                return Err(rt_err(format!(
                    "ranma.option(\"{key}\"): `{}` is one of ranma's own settings; name the option after your plugin",
                    opt.group
                )));
            }
            if b.plugin_options.iter().any(|o| o.key == key) {
                return Err(rt_err(format!("ranma.option(\"{key}\"): declared twice")));
            }
            crate::options::set(&mut b.default_set, &key, default);
            b.plugin_options.push(opt);
            Ok(())
        })?,
    )?;
    {
        let values = values.clone();
        ranma.set(
            "get",
            lua.create_function(move |lua, key: String| {
                if let Some(b) = lua.app_data_ref::<Builder>() {
                    let is_theme = crate::options::builtin()
                        .iter()
                        .any(|o| o.key == key && o.home == crate::options::Home::Theme);
                    if is_theme {
                        return Err(rt_err(format!(
                            "ranma.get(\"{key}\"): the theme is not loaded yet while the configuration loads"
                        )));
                    }
                    let v = crate::options::get(&b.set_table, &key)
                        .or_else(|| crate::options::get(&b.default_set, &key));
                    return match v {
                        Some(v) => lua.to_value(v),
                        None if known_key(&b, &key) => Ok(Value::Nil),
                        None => Err(rt_err(format!("ranma.get: no option `{key}`"))),
                    };
                }
                let v = values.borrow();
                let Some(o) = v.options.iter().find(|o| o.key == key) else {
                    return Err(rt_err(format!("ranma.get: no option `{key}`")));
                };
                match v.layers.effective(o) {
                    Some(val) => lua.to_value(&val),
                    None => Ok(Value::Nil),
                }
            })?,
        )?;
    }
    crate::luaui::install(lua, &ranma)?;
    crate::luascreen::install(lua, &ranma)?;
    crate::store::Stores::new(crate::store::dir()).install(lua, &ranma)?;
    {
        let user = user.clone();
        ranma.set(
            "emit",
            lua.create_function(move |lua, (name, data): (String, Value)| {
                if lua.app_data_ref::<Runtime>().is_none() {
                    return Err(rt_err(
                        "ranma.emit only works inside binds, hooks, modules and timers, \
                         not at config load",
                    ));
                }
                user.emit(lua, &name, data)
            })?,
        )?;
    }
    crate::jobs::install(lua, &ranma, jobs, |lua, f| {
        match lua.app_data_mut::<Builder>() {
            Some(mut b) => {
                f(&mut b.timers);
                true
            }
            None => false,
        }
    })?;
    lua.globals().set("ranma", ranma.clone())?;
    lua.load(crate::placement::HELPERS)
        .set_name("ranma.h and ranma.v")
        .exec()?;
    lua.globals().set("ranma", ranma)
}

/// Load the defaults, then `<config_dir>/init.lua` if it exists, then the theme.
pub fn load(config_dir: Option<&Path>) -> Result<Config> {
    load_as(config_dir, None)
}

/// [`load`] for a profile: its `setup`, when it has one, runs after
/// everything else the configuration is made of. The profile is not put in
/// use; the caller does that (`Config::use_profile`).
pub fn load_as(config_dir: Option<&Path>, profile: Option<&str>) -> Result<Config> {
    load_dir_as(config_dir, crate::hako::dir().as_deref(), profile)
}

impl Config {
    /// What a server begins in when it begins in the profile `name`, a start or
    /// an upgrade: loaded again, so its setup runs in the load, with its set,
    /// bar and theme over that. A profile that will not load leaves this
    /// configuration as it is and says why, for a server must still come up.
    pub fn in_profile(self, config_dir: Option<&Path>, name: &str) -> Config {
        self.in_profile_from(config_dir, crate::hako::dir().as_deref(), name)
    }

    fn in_profile_from(
        mut self,
        config_dir: Option<&Path>,
        hako_dir: Option<&Path>,
        name: &str,
    ) -> Config {
        let loaded = load_dir_as(config_dir, hako_dir, Some(name)).and_then(|mut c| {
            c.use_profile(Some(name)).map_err(anyhow::Error::msg)?;
            Ok(c)
        });
        match loaded {
            Ok(c) => c,
            Err(e) => {
                self.warnings
                    .push(format!("profile {name} did not load: {e:#}"));
                self
            }
        }
    }
}

/// [`load`] with hako's directory given, or left out with `None` (tests, which
/// must not pick up the machine's own clone).
pub fn load_dir(config_dir: Option<&Path>, hako_dir: Option<&Path>) -> Result<Config> {
    load_dir_as(config_dir, hako_dir, None)
}

fn load_dir_as(
    config_dir: Option<&Path>,
    hako_dir: Option<&Path>,
    profile: Option<&str>,
) -> Result<Config> {
    let user_file = config_dir
        .map(|d| d.join("init.lua"))
        .filter(|p| p.is_file());
    let user_src = match &user_file {
        Some(p) => {
            Some(std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?)
        }
        None => None,
    };
    load_full(
        config_dir,
        user_file,
        user_src.as_deref(),
        hako_dir,
        profile,
    )
}

/// [`load`] with the user source passed in, so tests need no files for it,
/// and without hako: a test machine's own clone must not load into every test.
pub fn load_from(
    config_dir: Option<&Path>,
    user_file: Option<PathBuf>,
    user_src: Option<&str>,
) -> Result<Config> {
    load_full(config_dir, user_file, user_src, None, None)
}

/// [`load_from`] for a profile, as [`load_as`].
pub fn load_from_as(
    config_dir: Option<&Path>,
    user_file: Option<PathBuf>,
    user_src: Option<&str>,
    profile: Option<&str>,
) -> Result<Config> {
    load_full(config_dir, user_file, user_src, None, profile)
}

/// The whole load. `hako_dir` is where hako is, or would be cloned to; `None`
/// leaves the plugin manager out entirely (tests).
pub fn load_full(
    config_dir: Option<&Path>,
    user_file: Option<PathBuf>,
    user_src: Option<&str>,
    hako_dir: Option<&Path>,
    profile: Option<&str>,
) -> Result<Config> {
    load_layers(config_dir, user_file, user_src, hako_dir, profile, true)
}

/// The configuration as the person's own files make it, without what the
/// settings panel saved: what `export_settings` checks a merge against.
pub fn load_without_panel(
    config_dir: &Path,
    hako_dir: Option<&Path>,
    profile: Option<&str>,
) -> Result<Config> {
    let user_file = Some(config_dir.join("init.lua")).filter(|p| p.is_file());
    let user_src = match &user_file {
        Some(p) => {
            Some(std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?)
        }
        None => None,
    };
    load_layers(
        Some(config_dir),
        user_file,
        user_src.as_deref(),
        hako_dir,
        profile,
        false,
    )
}

fn load_layers(
    config_dir: Option<&Path>,
    user_file: Option<PathBuf>,
    user_src: Option<&str>,
    hako_dir: Option<&Path>,
    profile: Option<&str>,
    with_panel: bool,
) -> Result<Config> {
    // Renames said by an earlier load (a theme preview) are not this one's.
    crate::renames::take();
    let lua = Lua::new();
    lua.set_app_data(Builder::default());
    let watchdog = Watchdog::default();
    let jobs = crate::jobs::Jobs::default();
    let user_events = UserEvents::default();
    let values = Values::default();
    // mlua's error is not Send without its `send` feature, so it cannot go through
    // anyhow's `.context` directly; its Display is all we need from it anyway.
    install_api(&lua, config_dir, &jobs, &user_events, &values, &watchdog)
        .and_then(|()| watchdog.install(&lua))
        .map_err(|e| anyhow::anyhow!("{e}"))
        .context("installing the ranma Lua API")?;

    watchdog
        .run(LOAD_BUDGET, || {
            lua.load(DEFAULT_INIT_LUA)
                .set_name("@<built-in init.lua>")
                .exec()
        })
        .map_err(|e| anyhow::anyhow!("{e}"))
        .context("the built-in default config failed (this is a ranma bug)")?;
    {
        let mut b = lua
            .app_data_mut::<Builder>()
            .expect("builder installed above");
        b.default_set = b.set_table.clone();
    }

    // hako loads on `require("hako")`, from a plugin file or init.lua, when
    // the setting still asks for it at that moment: a searcher, not a path
    // entry, so `plugin_manager = "none"` written before the require holds.
    if let Some(hako) = hako_dir.filter(|d| d.is_dir()) {
        install_hako_searcher(&lua, &watchdog, config_dir, hako)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("installing the hako searcher")?;
    }

    let mut plugins = Vec::new();
    if let Some(dir) = config_dir {
        let found = PluginDirs::find(dir);
        found
            .put_on_path(&lua)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("setting `require`'s path")?;
        lua.app_data_mut::<Builder>()
            .expect("builder installed above")
            .packages
            .clone_from(&found.packages);
        for file in &found.files {
            plugins.push(source_plugin(&lua, &watchdog, file));
        }
    }

    if let Some(src) = user_src {
        let name = user_file
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "init.lua".into());
        // Lua errors carry their own "file:line:" prefix and traceback, which anyhow's
        // chain would otherwise bury under a generic "callback error".
        watchdog
            .run(LOAD_BUDGET, || {
                lua.load(src).set_name(format!("@{name}")).exec()
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }

    let panel = match config_dir {
        Some(dir) if with_panel => read_settings_file(&dir.join(SETTINGS_FILE))?,
        _ => PanelFile::default(),
    };

    // hako, when init.lua said nothing about it: set up with the default
    // specs, as a plugin file is sourced (its own second, dropped whole on an
    // error, named in `ranma health`). Before the panel's file, so hako's own
    // options are declared by the time that file names them.
    let hako = match hako_dir {
        None => crate::hako::State::Off,
        Some(dir) => {
            let panel_off = panel
                .set
                .get("plugin_manager")
                .and_then(toml::Value::as_str)
                .is_some_and(|v| v == "none");
            let wanted = !panel_off
                && lua
                    .app_data_ref::<Builder>()
                    .expect("builder installed above")
                    .settings
                    .plugin_manager
                    == PluginManager::Hako;
            if !wanted {
                crate::hako::State::Off
            } else if !dir.is_dir() {
                crate::hako::State::Missing(dir.to_path_buf())
            } else {
                let loaded: bool = lua
                    .globals()
                    .get::<Table>("package")
                    .and_then(|p| p.get::<Table>("loaded"))
                    .and_then(|l| l.contains_key("hako"))
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                if !loaded {
                    plugins.push(source_plugin_src(
                        &lua,
                        &watchdog,
                        dir,
                        crate::hako::DEFAULT_SETUP,
                        "@<hako default setup>",
                    ));
                }
                crate::hako::State::Loaded(dir.to_path_buf())
            }
        }
    };

    // The settings panel's file, over everything a person wrote.
    let mut warnings = Vec::new();
    {
        let mut b = lua
            .app_data_mut::<Builder>()
            .expect("builder installed above");
        let file_set = b.set_table.clone();
        let mut apply = panel.set.clone();
        // Renamed first, so an old name is not taken for a missing plugin's.
        crate::renames::table(crate::renames::Kind::Setting, &mut apply, SETTINGS_FILE)
            .map_err(anyhow::Error::msg)?;
        // A plugin that did not load leaves its saved options with nothing to
        // apply to. They are kept, for when it loads again, and said; one
        // broken plugin must not stop ranma from starting.
        let groups: Vec<String> = apply.keys().cloned().collect();
        for g in groups {
            let builtin = crate::options::get(&b.default_set, &g).is_some()
                || SETTINGS_ONLY_IN_LUA.contains(&g.as_str());
            if !builtin {
                apply.remove(&g);
                warnings.push(format!(
                    "{SETTINGS_FILE}: `{g}` is no option ranma knows now (a plugin that did not load?); kept, not applied"
                ));
            }
        }
        apply_set(&mut b, apply, SETTINGS_FILE).map_err(|e| anyhow::anyhow!("{e}"))?;
        b.set_table = file_set;
    }

    // The profile's setup, last: over init.lua and over settings.toml, so a
    // theme it sets wins over one choose_theme saved. What it sets is not
    // the file's, so the settings panel goes on reading init.lua's values.
    let setup = profile.and_then(|name| {
        let b = lua
            .app_data_ref::<Builder>()
            .expect("builder installed above");
        b.profiles
            .get(name)
            .and_then(|p| p.setup.clone())
            .map(|k| (name, k))
    });
    if let Some((name, key)) = setup {
        let kept = {
            let mut b = lua
                .app_data_mut::<Builder>()
                .expect("builder installed above");
            b.setup_set = Some(toml::Table::new());
            b.set_table.clone()
        };
        let f: Function = lua
            .registry_value(&key)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        watchdog
            .run(LOAD_BUDGET, || f.call::<()>(()))
            .map_err(|e| anyhow::anyhow!("ranma.profile(\"{name}\") setup: {e}"))?;
        let mut b = lua
            .app_data_mut::<Builder>()
            .expect("builder installed above");
        b.set_table = kept;
        let set = b.setup_set.take().unwrap_or_default();
        // The setup may have declared the profile again; it is the one in
        // the builder now that is put in use.
        if let Some(p) = b.profiles.get_mut(name) {
            p.setup_set = set;
        }
    }

    let mut builder = lua
        .remove_app_data::<Builder>()
        .expect("builder installed above");
    plugins.append(&mut builder.added_loads);
    // A system module the bar names but nobody configured gets its defaults.
    let named: Vec<String> = builder.bar.all().cloned().collect();
    for name in named {
        if !builder.modules.contains_key(&name)
            && let Some(def) = system_module(&name, None, None, ModuleNested::Follow)
        {
            builder.modules.insert(name, def);
        }
    }
    // Options set on a module defined elsewhere (a plugin's), after the
    // whole load, so either call may come first (c515). A format is read
    // as the module reads one: a fields module's against its fields, an
    // exec or system module's as its `%s` line.
    for name in std::mem::take(&mut builder.module_options_only) {
        let who = format!("ranma.module(\"{name}\")");
        let Some(def) = builder.modules.get_mut(&name) else {
            anyhow::bail!(
                "{who}: sets options on a module nobody defined (define it with render or exec, or check the name its plugin gives it)"
            );
        };
        let Some(fmt) = builder.module_formats.remove(&name) else {
            continue;
        };
        match &mut def.kind {
            ModuleKind::Lua {
                fields: Some(f), ..
            } => {
                f.format = f.format(&who, &fmt).map_err(|e| anyhow::anyhow!(e))?;
            }
            ModuleKind::Lua { fields: None, .. } => anyhow::bail!(
                "{who}: format: `{name}` shows text its plugin writes, with no fields to format; its plugin has to offer them (fields and a format in its ranma.module)"
            ),
            ModuleKind::Exec { format, .. }
            | ModuleKind::Cpu { format }
            | ModuleKind::Mem { format } => *format = Some(fmt),
        }
    }
    // A rail's rows, read as the module's own format is.
    for (name, rail) in &mut builder.module_rails {
        let Some(RailFormat::Given(fmt)) = &rail.format else {
            continue;
        };
        let who = format!("ranma.module(\"{name}\")");
        rail.format = Some(match builder.modules.get(name).map(|m| &m.kind) {
            Some(ModuleKind::Lua {
                fields: Some(f), ..
            }) => RailFormat::Fields(
                f.format(&who, fmt)
                    .map_err(|e| anyhow::anyhow!(e.replace(": format", ": rail_format")))?,
            ),
            Some(ModuleKind::Exec { .. } | ModuleKind::Cpu { .. } | ModuleKind::Mem { .. })
                if fmt.contains("%s") =>
            {
                RailFormat::Line(fmt.clone())
            }
            Some(ModuleKind::Exec { .. } | ModuleKind::Cpu { .. } | ModuleKind::Mem { .. }) => {
                anyhow::bail!("{who}: rail_format shows the value where it has `%s`")
            }
            Some(ModuleKind::Lua { fields: None, .. }) => anyhow::bail!(
                "{who}: rail_format needs fields to show; for a module of text, rail is a function"
            ),
            None => anyhow::bail!("{who}: rail_format: `{name}` has no value to show"),
        });
    }
    // Checked after the whole file ran, so a module may be defined after the
    // ranma.bar call that uses it.
    if let Some(unknown) = builder
        .bar
        .all()
        .chain(builder.profiles.values().flat_map(Profile::modules))
        .find(|m| !BUILTIN_MODULES.contains(&m.as_str()) && !builder.modules.contains_key(*m))
    {
        let builtins: Vec<&str> = BUILTIN_MODULES
            .iter()
            .copied()
            .chain(SYSTEM_MODULES.iter().map(|(n, _)| *n))
            .collect();
        anyhow::bail!(
            "ranma.bar: unknown module `{unknown}` (define it with ranma.module, or use a built-in: {})",
            builtins.join(", ")
        );
    }
    // The title row's pieces, after the whole file too: a piece may be
    // defined after the ranma.titlebar call that names it.
    let layouts = builder
        .titlebar
        .iter()
        .map(|t| ("ranma.titlebar".to_string(), t.all().collect::<Vec<_>>()))
        .chain(builder.profiles.iter().map(|(n, p)| {
            (
                format!("ranma.profile(\"{n}\") titlebar"),
                p.pieces().collect(),
            )
        }));
    for (who, names) in layouts {
        for (i, name) in names.iter().enumerate() {
            if let Some(owner) = name.strip_prefix(BADGE_PIECE) {
                if owner != RULES_BADGE_OWNER && !builder.badge_owners.iter().any(|o| o == owner) {
                    let known: Vec<&str> = std::iter::once(RULES_BADGE_OWNER)
                        .chain(builder.badge_owners.iter().map(String::as_str))
                        .collect();
                    let known = format!("declared: {}", known.join(", "));
                    anyhow::bail!(
                        "{who}: `{name}` names a badge owner nobody declared ({known}; a plugin declares its own with ranma.badge_owner)"
                    );
                }
            } else if !BUILTIN_PIECES.contains(&name.as_str())
                && !builder.title_pieces.contains_key(*name)
            {
                anyhow::bail!(
                    "{who}: unknown piece `{name}` (define it with ranma.title_piece, or use a built-in: {})",
                    BUILTIN_PIECES.join(", ")
                );
            }
            if names[..i].contains(name) {
                anyhow::bail!("{who}: `{name}` is listed twice");
            }
        }
    }
    // Also after the whole file: a profile may name a toolbar defined later.
    for (pname, p) in &builder.profiles {
        if let Some(t) = p
            .toolbars
            .iter()
            .flatten()
            .find(|t| !builder.toolbars.iter().any(|(n, _)| n == *t))
        {
            anyhow::bail!(
                "ranma.profile(\"{pname}\"): unknown toolbar `{t}` (define it with ranma.toolbar)"
            );
        }
    }
    // Shown in the order they were defined, whatever order they were named in.
    let order = |shown: &mut Vec<String>, defs: &[(String, ToolbarDef)]| {
        shown.sort_by_key(|s| defs.iter().position(|(n, _)| n == s));
        shown.dedup();
    };
    order(&mut builder.toolbars_shown, &builder.toolbars);
    for p in builder.profiles.values_mut() {
        if let Some(t) = &mut p.toolbars {
            order(t, &builder.toolbars);
        }
    }
    let (theme, file_theme) = theme::load_over(
        &builder.settings.theme,
        &theme::theme_dirs(config_dir),
        Some(&panel.theme),
    )?;
    // A module's style, a group's and a piece's name roles the theme may
    // lack: not checked here, for the theme is not final until a profile is
    // put in use. `Config::role_warning` says which are drawn as normal.
    // The profile to start in must be one: checked once every file has
    // declared its own (a plugin's profiles load after init.lua).
    if let Some(p) = &builder.settings.start_profile
        && !builder.profiles.contains_key(p)
    {
        let mut known: Vec<&String> = builder.profiles.keys().collect();
        known.sort();
        anyhow::bail!(
            "ranma.set: profile = \"{p}\" is no declared profile ({})",
            if known.is_empty() {
                "none is declared".to_string()
            } else {
                known
                    .iter()
                    .map(|k| k.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        );
    }
    // A profile's theme keys go over settings.toml's [theme], over the
    // theme: checked now, so a typo is a config error and not a surprise
    // the first time the profile is used.
    for (name, p) in builder.profiles.iter_mut() {
        if let Some(t) = &p.theme {
            // `base` names the theme file the profile is built over, instead
            // of the one in use; the other keys go over it as before.
            let mut t = t.clone();
            let base = match t.remove("base") {
                None => builder.settings.theme.clone(),
                Some(toml::Value::String(b)) => b,
                Some(v) => anyhow::bail!(
                    "ranma.profile(\"{name}\"): theme.base must be a theme's name, not {}",
                    v.type_str()
                ),
            };
            let mut overlay = panel.theme.clone();
            theme::merge_into(&mut overlay, t);
            let (built, _) =
                theme::load_over(&base, &theme::theme_dirs(config_dir), Some(&overlay))
                    .with_context(|| format!("ranma.profile(\"{name}\"): theme"))?;
            p.built = Some(built);
        }
    }
    {
        let mut options = crate::options::builtin();
        options.extend(builder.plugin_options.iter().cloned());
        let mut v = values.0.borrow_mut();
        v.options = options;
        v.layers = crate::options::Layers {
            default_set: std::mem::take(&mut builder.default_set),
            file_set: std::mem::take(&mut builder.set_table),
            panel_set: panel.set,
            default_theme: theme::resolved(theme::DEFAULT_THEME_NAME, &[])?,
            file_theme,
            panel_theme: panel.theme,
            ..Default::default()
        };
    }
    // Keys inside folders, now that every folder is declared; then folders
    // left with no keys. One a failed plugin emptied stays, drawn as empty:
    // that plugin's error is already reported, and the folder is better shown
    // than a key that silently does nothing.
    for (keys, path, bind) in std::mem::take(&mut builder.nested) {
        put_nested(&mut builder.binds, &keys, &path, bind)?;
    }
    if plugins.iter().all(|p| p.error.is_none())
        && let Some((keys, name)) = empty_folder(&builder.binds, "")
    {
        anyhow::bail!("folder \"{name}\" on {keys} has no keys");
    }
    // A bind may name a mode declared after it; by now all are, so a name
    // that is none of them is an error here, as an unknown action is.
    {
        let tables = builder
            .binds
            .values()
            .chain(builder.global_binds.values())
            .chain(builder.modes.values().flat_map(|m| m.binds.values()));
        for b in tables {
            if let BindAction::Builtin(Action::Mode(m)) = &b.action
                && !builder.modes.contains_key(m)
            {
                anyhow::bail!("`mode {m}`: no ranma.mode is called {m}");
            }
        }
    }
    jobs.adopt(std::mem::take(&mut builder.timers));
    *user_events.hooks.borrow_mut() = std::mem::take(&mut builder.user_hooks);

    // A layout naming a policy only an earlier configuration declared.
    if let Layout::Lua(id) = builder.settings.layout
        && !builder.placements.iter().any(|(i, _)| *i == id)
    {
        anyhow::bail!(
            "layout `{}`: no ranma.placement by that name in this configuration",
            crate::placement::name(id)
        );
    }
    Ok(Config {
        modes: std::mem::take(&mut builder.modes),
        commands: std::mem::take(&mut builder.commands),
        base: (
            builder.settings.clone(),
            builder.bar.clone(),
            builder.toolbars_shown.clone(),
        ),
        base_theme: theme.clone(),
        base_titlebar: builder.titlebar.clone(),
        titlebar: builder.titlebar,
        title_pieces: builder.title_pieces,
        copy_binds: builder.copy_binds,
        hint_patterns: builder.hint_patterns,
        toolbars: builder.toolbars,
        toolbars_shown: builder.toolbars_shown,
        profile_entries: profile_entries(&builder.profiles),
        profiles: builder.profiles,
        profile: None,
        profile_layout: None,
        settings: builder.settings,
        binds: builder.binds,
        group_order: builder.group_order,
        global_binds: builder.global_binds,
        hooks: builder.hooks,
        bar: builder.bar,
        modules: builder.modules,
        module_styles: builder.module_styles,
        module_hover_styles: builder.module_hover_styles,
        module_fits: builder.module_fits,
        module_rails: builder.module_rails,
        workspaces_shown: builder.workspaces_shown,
        separator_text: builder
            .separator_text
            .unwrap_or_else(|| crate::bar::RULE_TEXT.to_string()),
        workspaces_numbers_only: builder.workspaces_numbers_only,
        workspaces_nested_theme: builder.workspaces_nested_theme,
        workspaces_nested: builder.workspaces_nested,
        title_nested: builder.title_nested,
        rules: builder.rules,
        placements: builder.placements,
        mouse_binds: builder.mouse_binds,
        session_accents: builder.session_accents,
        layouts: builder.layouts,
        theme,
        source: user_file,
        plugins,
        packages: builder.added,
        hako,
        warnings: crate::renames::take().into_iter().chain(warnings).collect(),
        load_error: None,
        watchdog,
        jobs,
        user_events,
        values,
        lua,
    })
}

/// Where the settings panel saves, in the config directory.
pub const SETTINGS_FILE: &str = "settings.toml";

/// Top-level settings that exist but have no default in the built-in
/// init.lua (so `default_set` cannot vouch for them).
const SETTINGS_ONLY_IN_LUA: [&str; 2] = ["shell", "paste"];

/// What `settings.toml` holds: `[set]`, as `ranma.set` takes it, and
/// `[theme]`, merged over the theme in use.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PanelFile {
    pub set: toml::Table,
    pub theme: toml::Table,
}

/// Read `settings.toml`, strictly: only `[set]` and `[theme]`. No file is an
/// empty one.
pub fn read_settings_file(path: &Path) -> Result<PanelFile> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PanelFile::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let mut t: toml::Table = text
        .parse()
        .with_context(|| format!("parsing {}", path.display()))?;
    let mut table = |k: &str| -> Result<toml::Table> {
        match t.remove(k) {
            None => Ok(toml::Table::new()),
            Some(toml::Value::Table(t)) => Ok(t),
            Some(_) => anyhow::bail!("{}: `{k}` must be a table", path.display()),
        }
    };
    let out = PanelFile {
        set: table("set")?,
        theme: table("theme")?,
    };
    if let Some(k) = t.keys().next() {
        anyhow::bail!(
            "{}: unknown table `{k}` (expected [set] and [theme])",
            path.display()
        );
    }
    Ok(out)
}

/// Write `settings.toml` whole, by a write and a rename: a crash leaves the
/// old file or the new one.
pub fn write_settings_file(path: &Path, f: &PanelFile) -> Result<()> {
    let mut root = toml::Table::new();
    if !f.set.is_empty() {
        root.insert("set".into(), toml::Value::Table(f.set.clone()));
    }
    if !f.theme.is_empty() {
        root.insert("theme".into(), toml::Value::Table(f.theme.clone()));
    }
    let text = format!(
        "# Written by ranma's settings panel. init.lua and the theme say the rest;\n\
         # what is here wins over them. Edit it by hand if you like: it is read\n\
         # as strictly as they are.\n{}",
        toml::to_string(&root).context("writing the settings")?
    );
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

/// Every option and where each value comes from, shared between the
/// configuration and `ranma.get`.
#[derive(Debug, Clone, Default)]
pub struct Values(Rc<std::cell::RefCell<ValueState>>);

#[derive(Debug, Clone, Default)]
pub struct ValueState {
    pub options: Vec<crate::options::Opt>,
    pub layers: crate::options::Layers,
}

impl Values {
    pub fn borrow(&self) -> std::cell::Ref<'_, ValueState> {
        self.0.borrow()
    }
    pub fn borrow_mut(&self) -> std::cell::RefMut<'_, ValueState> {
        self.0.borrow_mut()
    }
}

/// Apply ranma's own settings from a table, as `ranma.set` would: the
/// settings panel's live edits go through here, so they are checked exactly
/// as a file's are. A plugin's group is not ranma's own and must not be in it.
pub fn patch_settings(s: &mut Settings, t: toml::Table, who: &str) -> Result<(), String> {
    let patch: SettingsPatch = toml::Value::Table(t)
        .try_into()
        .map_err(|e| format!("{who}: {e}"))?;
    apply_settings(s, patch, who)
}

fn known_key(b: &Builder, key: &str) -> bool {
    crate::options::builtin().iter().any(|o| o.key == key)
        || b.plugin_options.iter().any(|o| o.key == key)
}

/// Apply a `ranma.set` table: a plugin's group to its declared options,
/// checked; the rest as ranma's own settings, parsed as strictly as ever.
/// Both are kept in the builder's TOML, for the settings panel.
fn apply_set(b: &mut Builder, mut t: toml::Table, who: &str) -> Result<(), String> {
    crate::renames::table(crate::renames::Kind::Setting, &mut t, who)?;
    let mut plugin = toml::Table::new();
    let groups: Vec<String> = b.plugin_options.iter().map(|o| o.group.clone()).collect();
    for g in groups {
        if let Some(v) = t.remove(&g) {
            plugin.insert(g, v);
        }
    }
    fn leaves(prefix: &str, v: &toml::Value, out: &mut Vec<(String, toml::Value)>) {
        match v {
            toml::Value::Table(t) => {
                for (k, v) in t {
                    leaves(&format!("{prefix}.{k}"), v, out)
                }
            }
            v => out.push((prefix.to_string(), v.clone())),
        }
    }
    let mut set = Vec::new();
    for (g, v) in &plugin {
        if !v.is_table() {
            return Err(format!(
                "{who}: `{g}` is a plugin's options; give a table: {g} = {{ ... }}"
            ));
        }
        leaves(g, v, &mut set);
    }
    for (key, v) in &set {
        let Some(o) = b.plugin_options.iter().find(|o| &o.key == key) else {
            let known: Vec<&str> = b
                .plugin_options
                .iter()
                .filter(|o| key.starts_with(&format!("{}.", o.group)))
                .map(|o| o.key.as_str())
                .collect();
            return Err(format!(
                "{who}: no option `{key}` (declared: {})",
                known.join(", ")
            ));
        };
        crate::options::check(o, v).map_err(|e| format!("{who}: {e}"))?;
    }
    let patch: SettingsPatch = toml::Value::Table(t.clone())
        .try_into()
        .map_err(|e| format!("{who}: {e}"))?;
    apply_settings(&mut b.settings, patch, who)?;
    if let Some(rec) = &mut b.setup_set {
        crate::options::merge(rec, t.clone());
        crate::options::merge(rec, plugin.clone());
    }
    crate::options::merge(&mut b.set_table, t);
    crate::options::merge(&mut b.set_table, plugin);
    Ok(())
}

/// How deep `ranma.emit` may nest (a handler emitting, whose handler emits,
/// ...) before it is refused: past this it is a loop, not a design.
const MAX_EMIT_DEPTH: usize = 8;

/// Plugins' own events (`ranma.on("user:<name>")`, `ranma.emit`): handlers
/// run there and then, inside the call that emitted, as Neovim's `User`
/// autocommands do.
#[derive(Debug, Clone, Default)]
struct UserEvents {
    hooks: Rc<std::cell::RefCell<HashMap<String, Vec<Rc<RegistryKey>>>>>,
    depth: Rc<Cell<usize>>,
}

impl UserEvents {
    fn emit(&self, lua: &Lua, name: &str, data: Value) -> mlua::Result<()> {
        let keys = self.hooks.borrow().get(name).cloned().unwrap_or_default();
        if keys.is_empty() {
            return Ok(());
        }
        if self.depth.get() >= MAX_EMIT_DEPTH {
            return Err(rt_err(format!(
                "ranma.emit(\"{name}\"): events nested {MAX_EMIT_DEPTH} deep; stopped"
            )));
        }
        self.depth.set(self.depth.get() + 1);
        let result = keys
            .iter()
            .try_for_each(|k| lua.registry_value::<Function>(k)?.call::<()>(data.clone()));
        self.depth.set(self.depth.get() - 1);
        result
    }
}

/// How long the built-in defaults, one plugin file, or `init.lua` may run
/// while loading. Generous: a load is rare and may `require` a lot.
pub const LOAD_BUDGET: Duration = Duration::from_secs(1);
/// How long one call into Lua may run once ranma is up: a bind, a hook, a
/// module's `render`. Past it the callback is stopped with an error.
pub const CALL_BUDGET: Duration = Duration::from_millis(200);

/// A deadline that Lua's instruction hook checks, so a loop in a plugin costs
/// an error instead of the terminal (DESIGN.md, "Plugins: Neovim's shape").
#[derive(Debug, Clone, Default)]
pub struct Watchdog(Rc<Cell<Option<(Instant, Duration)>>>);

impl Watchdog {
    fn install(&self, lua: &Lua) -> mlua::Result<()> {
        let w = self.clone();
        let hook = move |_: &Lua, _: &mlua::debug::Debug| match w.0.get() {
            Some((_, budget)) if w.overdue() => Err(rt_err(format!(
                "stopped: ran longer than {} ms",
                budget.as_millis()
            ))),
            _ => Ok(mlua::VmState::Continue),
        };
        // Often enough to stop a loop within a few ms of its budget, rarely
        // enough that the clock read is lost in the noise.
        let every = mlua::HookTriggers::new().every_nth_instruction(10_000);
        // The global hook, not `set_hook`: it is set on the main thread, and
        // Lua's own `coroutine.create` copies the hook of the thread that made
        // it. A per-thread hook would be copied too, but mlua finds its
        // callback by thread, and a coroutine it did not make has none.
        lua.set_global_hook(every, hook)?;
        // The hook's error can be caught, and a loop around a `pcall` would
        // catch it forever: the hook nearly always fires inside the call. So
        // past the deadline, whatever catches errors passes them on.
        let w = self.clone();
        let overdue = lua.create_function(move |_, ()| Ok(w.overdue()))?;
        lua.load(
            r#"
            local overdue = ...
            local error, pcall, xpcall, resume = error, pcall, xpcall, coroutine.resume
            local function pass(ok, ...)
              if not ok and overdue() then error((...), 0) end
              return ok, ...
            end
            _G.pcall = function(...) return pass(pcall(...)) end
            _G.xpcall = function(...) return pass(xpcall(...)) end
            coroutine.resume = function(...) return pass(resume(...)) end
            "#,
        )
        .set_name("@<ranma watchdog>")
        .call::<()>(overdue)
    }

    fn overdue(&self) -> bool {
        self.0
            .get()
            .is_some_and(|(start, budget)| start.elapsed() > budget)
    }

    /// Run `f` with `budget` to spend. A run inside another (a hook fired by
    /// an action a bind ran) shares the outer deadline instead of resetting it.
    pub fn run<R>(&self, budget: Duration, f: impl FnOnce() -> R) -> R {
        let outer = self.0.get();
        if outer.is_none() {
            self.0.set(Some((Instant::now(), budget)));
        }
        let out = f();
        if outer.is_none() {
            self.0.set(None);
        }
        out
    }

    /// Run `f` with a `budget` of its own, the outer run's clock stopped
    /// meanwhile: a plugin that `ranma.packadd` sources from `init.lua` gets
    /// a plugin's second, and neither spends the other's.
    fn run_apart<R>(&self, budget: Duration, f: impl FnOnce() -> R) -> R {
        let outer = self.0.get();
        let start = Instant::now();
        self.0.set(Some((start, budget)));
        let out = f();
        self.0
            .set(outer.map(|(since, b)| (since + start.elapsed(), b)));
        out
    }
}

/// One plugin file sourced at load, for the bar and `--check-config`.
#[derive(Debug, Clone)]
pub struct PluginLoad {
    pub path: PathBuf,
    pub took: Duration,
    /// Why it was dropped; `None` when it loaded.
    pub error: Option<String>,
}

/// Neovim's layout under the config directory (DESIGN.md, "Plugins: Neovim's
/// shape"): `lua/` on `require`'s path, `plugin/*.lua` sourced, and each
/// `pack/*/start/*/` a package carrying its own `lua/` and `plugin/`.
#[derive(Debug, Default, PartialEq)]
struct PluginDirs {
    /// Searched by `require` in this order: the user's own `lua/` first, so a
    /// module of theirs shadows a package's.
    lua: Vec<PathBuf>,
    /// Sourced in this order: packages first, then the user's own
    /// `plugin/`, so their own plugins run last and win.
    files: Vec<PathBuf>,
    /// The `pack/*/start/*` packages, so `ranma.packadd` does not load one
    /// of them a second time.
    packages: Vec<PathBuf>,
}

impl PluginDirs {
    fn find(config_dir: &Path) -> PluginDirs {
        let mut packages: Vec<PathBuf> = sorted_entries(&config_dir.join("pack"))
            .into_iter()
            .flat_map(|pack| sorted_entries(&pack.join("start")))
            .filter(|p| p.is_dir())
            .collect();
        let mut out = PluginDirs {
            packages: packages
                .iter()
                .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()))
                .collect(),
            ..PluginDirs::default()
        };
        packages.push(config_dir.to_path_buf());
        for root in packages.iter().rev() {
            let lua = root.join("lua");
            if lua.is_dir() {
                out.lua.push(lua);
            }
        }
        for root in &packages {
            out.files.extend(
                sorted_entries(&root.join("plugin"))
                    .into_iter()
                    .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "lua")),
            );
        }
        out
    }

    /// Put the `lua/` directories in front of `package.path`, keeping the
    /// system's after them.
    fn put_on_path(&self, lua: &Lua) -> mlua::Result<()> {
        if self.lua.is_empty() {
            return Ok(());
        }
        let package: Table = lua.globals().get("package")?;
        let rest: String = package.get("path")?;
        let mut path = String::new();
        for d in &self.lua {
            let d = d.display();
            path.push_str(&format!("{d}/?.lua;{d}/?/init.lua;"));
        }
        path.push_str(&rest);
        package.set("path", path)
    }
}

/// A directory's entries, sorted by name; nothing if it does not exist.
fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    out.sort();
    out
}

impl Builder {
    /// Drop the folder keys recorded so far behind `path` (`"y s"` behind
    /// `y`): the key at `path` is no longer the folder they were bound in.
    fn forget_behind(&mut self, path: &[Chord]) {
        self.nested
            .retain(|(_, p, _)| !(p.len() > path.len() && p.starts_with(path)));
    }
}

/// Bind (or, with `None`, unbind) `path` inside its folders: every chord but
/// the last must be a folder by now.
fn put_nested(
    top: &mut HashMap<Chord, Bind>,
    keys: &str,
    path: &[Chord],
    bind: Option<Bind>,
) -> Result<()> {
    let (last, folders) = path.split_last().expect("two chords at least");
    let mut table = top;
    for (i, c) in folders.iter().enumerate() {
        let spelled = path[..=i]
            .iter()
            .map(Chord::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        table = match table.get_mut(c).map(|b| &mut b.action) {
            Some(BindAction::Folder(f)) => &mut f.binds,
            _ => anyhow::bail!(
                "ranma.bind(\"{keys}\"): `{spelled}` is not a folder (make it one with ranma.bind(\"{spelled}\", {{ folder = NAME }}))"
            ),
        };
    }
    match bind {
        Some(b) => {
            table.insert(*last, b);
        }
        None => {
            table.remove(last);
        }
    }
    Ok(())
}

/// The first folder with no keys, depth first in key order: its keys as
/// bound and its name.
fn empty_folder(table: &HashMap<Chord, Bind>, prefix: &str) -> Option<(String, String)> {
    let mut chords: Vec<&Chord> = table.keys().collect();
    chords.sort_by_key(|c| c.to_string());
    for c in chords {
        if let Some(f) = table[c].folder() {
            let keys = format!("{prefix}{c}");
            if f.binds.is_empty() {
                return Some((keys, f.name.clone()));
            }
            if let Some(found) = empty_folder(&f.binds, &format!("{keys} ")) {
                return Some(found);
            }
        }
    }
    None
}

/// Source one plugin file against a copy of the configuration built so far,
/// keeping its effects only if it finishes: a failing plugin is dropped
/// whole, never half-applied, and the others still load.
fn source_plugin(lua: &Lua, watchdog: &Watchdog, path: &Path) -> PluginLoad {
    match std::fs::read_to_string(path) {
        Ok(src) => source_plugin_src(lua, watchdog, path, &src, &format!("@{}", path.display())),
        Err(e) => PluginLoad {
            path: path.to_path_buf(),
            took: Duration::ZERO,
            error: Some(e.to_string()),
        },
    }
}

/// [`source_plugin`] for source already in hand, reported under `path`.
fn source_plugin_src(
    lua: &Lua,
    watchdog: &Watchdog,
    path: &Path,
    src: &str,
    name: &str,
) -> PluginLoad {
    let before = lua
        .app_data_ref::<Builder>()
        .expect("builder installed")
        .clone();
    let start = Instant::now();
    let result = watchdog
        .run_apart(LOAD_BUDGET, || lua.load(src).set_name(name).exec())
        .map_err(|e| e.to_string());
    if result.is_err() {
        lua.set_app_data(before);
    }
    PluginLoad {
        path: path.to_path_buf(),
        took: start.elapsed(),
        error: result.err(),
    }
}

/// A `package.searchers` entry, second after `package.preload`, that answers
/// `require("hako")` and `require("hako.*")` by `packadd`ing hako's directory
/// the first time, when `plugin_manager` is still `"hako"` at that moment;
/// the path searcher after it then finds the module. With `"none"` it says
/// so in require's error instead.
fn install_hako_searcher(
    lua: &Lua,
    watchdog: &Watchdog,
    config_dir: Option<&Path>,
    hako: &Path,
) -> mlua::Result<()> {
    let watchdog = watchdog.clone();
    let config_dir = config_dir.map(Path::to_path_buf);
    let hako = hako.to_path_buf();
    let searcher = lua.create_function(move |lua, name: String| {
        if name != "hako" && !name.starts_with("hako.") {
            return Ok(mlua::Value::Nil);
        }
        let wanted = lua
            .app_data_ref::<Builder>()
            .is_some_and(|b| b.settings.plugin_manager == PluginManager::Hako);
        if !wanted {
            return Ok(mlua::Value::String(lua.create_string(
                "\n\tno plugin manager: ranma.set { plugin_manager = \"none\" } is in effect",
            )?));
        }
        packadd(
            lua,
            &watchdog,
            config_dir.as_deref(),
            &hako.display().to_string(),
        )?;
        Ok(mlua::Value::Nil)
    })?;
    let package: Table = lua.globals().get("package")?;
    let searchers: Table = package.get("searchers")?;
    searchers.raw_insert(2, searcher)
}

/// `ranma.packadd(dir)`: Neovim's `:packadd`, for a package that lives
/// anywhere (a plugin manager's clones, a checkout being worked on). Its `lua/`
/// goes on `require`'s path after the user's own, and each `plugin/*.lua` is
/// sourced as a `pack/*/start` one is: dropped whole if it fails, named in
/// `ranma health`. Returns whether every file loaded, and the first error;
/// it raises only for a call that could never work.
fn packadd(
    lua: &Lua,
    watchdog: &Watchdog,
    config_dir: Option<&Path>,
    dir: &str,
) -> mlua::Result<(bool, Option<String>)> {
    if lua.app_data_ref::<Builder>().is_none() {
        return Err(loading_only());
    }
    let given = if let Some(rest) = dir.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .ok_or_else(|| rt_err("ranma.packadd: `~` with no HOME set"))?;
        PathBuf::from(home).join(rest)
    } else {
        let p = PathBuf::from(dir);
        match config_dir {
            Some(c) if p.is_relative() => c.join(p),
            _ => p,
        }
    };
    let Ok(root) = given
        .canonicalize()
        .map_err(|e| e.to_string())
        .and_then(|p| {
            if p.is_dir() {
                Ok(p)
            } else {
                Err("not a directory".into())
            }
        })
    else {
        return Ok((
            false,
            Some(format!("ranma.packadd: no package at {}", given.display())),
        ));
    };
    {
        let mut b = lua.app_data_mut::<Builder>().ok_or_else(loading_only)?;
        if b.packages.contains(&root) {
            return Ok((true, None));
        }
        b.packages.push(root.clone());
        b.added.push(root.clone());
    }
    let lua_dir = root.join("lua");
    if lua_dir.is_dir() {
        let package: Table = lua.globals().get("package")?;
        let path: String = package.get("path")?;
        let entry = format!("{0}/?.lua;{0}/?/init.lua;", lua_dir.display());
        // After the user's own lua/, so a module of theirs still shadows it.
        let own = config_dir.map(|c| format!("{0}/?.lua;{0}/?/init.lua;", c.join("lua").display()));
        let path = match own
            .as_deref()
            .and_then(|o| path.find(o).map(|i| i + o.len()))
        {
            Some(at) => format!("{}{entry}{}", &path[..at], &path[at..]),
            None => format!("{entry}{path}"),
        };
        package.set("path", path)?;
    }
    let mut first_error = None;
    for file in sorted_entries(&root.join("plugin"))
        .into_iter()
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "lua"))
    {
        let load = source_plugin(lua, watchdog, &file);
        if first_error.is_none() {
            first_error.clone_from(&load.error);
        }
        // Pushed after the source: a failed file put the builder back as it
        // was before it, and its record must survive that.
        lua.app_data_mut::<Builder>()
            .ok_or_else(loading_only)?
            .added_loads
            .push(load);
    }
    Ok((first_error.is_none(), first_error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::{Dir, WorkspaceTarget};

    fn with_user(src: &str) -> Result<Config> {
        load_from(None, None, Some(src))
    }

    #[test]
    fn an_exec_module_takes_a_timeout_of_its_own() {
        let cfg = with_user(
            r#"ranma.module("slow", { exec = "sleep 1", interval = 60, timeout = 20 })
               ranma.module("fast", { exec = "true", interval = 5 })"#,
        )
        .unwrap();
        let t = |n: &str| match &cfg.modules[n].kind {
            ModuleKind::Exec { timeout, .. } => *timeout,
            _ => unreachable!(),
        };
        assert_eq!(t("slow"), std::time::Duration::from_secs(20));
        assert_eq!(t("fast"), crate::bar::EXEC_TIMEOUT, "5 s unless it says");
        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        assert!(
            err(r#"ranma.module("x", { exec = "true", interval = 5, timeout = 0 })"#)
                .contains("0.1 to 600")
        );
        assert!(
            err(r#"ranma.module("x", { render = function() end, timeout = 5 })"#)
                .contains("exec module")
        );
    }

    #[test]
    fn the_double_click_window_is_one_setting() {
        let ms = |src: &str| {
            with_user(src)
                .unwrap()
                .settings
                .mouse_double_click
                .as_millis()
        };
        assert_eq!(ms(""), 400);
        assert_eq!(ms("ranma.set { mouse_double_click = 650 }"), 650);
        assert!(with_user("ranma.set { mouse_double_click = 50 }").is_err());
    }

    #[test]
    fn buffers_kept_is_a_setting_and_paste_buffer_takes_its_range() {
        assert_eq!(with_user("").unwrap().settings.buffers_kept, 50);
        assert_eq!(
            with_user("ranma.set { buffers_kept = 200 }")
                .unwrap()
                .settings
                .buffers_kept,
            200
        );
        assert!(with_user("ranma.set { buffers_kept = 0 }").is_err());
        assert!(with_user("ranma.set { buffers_kept = 1001 }").is_err());
        // Past the 50 it once stopped at; the run says when there are fewer.
        assert_eq!(
            "paste_buffer 120".parse::<Action>().unwrap(),
            Action::PasteBuffer(120)
        );
        assert!("paste_buffer 1001".parse::<Action>().is_err());
    }

    #[test]
    fn toasts_take_a_corner_and_a_default_time() {
        let cfg = with_user("ranma.set { toasts = { position = 'bottom_left', timeout = 2.5 } }")
            .unwrap();
        assert_eq!(
            cfg.settings.toast_position,
            crate::toast::Corner::BottomLeft
        );
        assert_eq!(
            cfg.settings.toast_timeout,
            std::time::Duration::from_millis(2500)
        );
        assert!(with_user("ranma.set { toasts = { position = 'middle' } }").is_err());
        assert!(with_user("ranma.set { toasts = { timeout = 0 } }").is_err());
        assert!(with_user("ranma.set { toasts = { size = 3 } }").is_err());
        assert!(cfg.settings.toast_pause_on_hover, "unless turned off");
        let off = with_user("ranma.set { toasts = { pause_on_hover = false } }").unwrap();
        assert!(!off.settings.toast_pause_on_hover);
        assert!(with_user("ranma.set { toasts = { pause_on_hover = 'no' } }").is_err());
    }

    #[test]
    fn the_wheel_scrolls_as_many_lines_as_set() {
        assert_eq!(with_user("").unwrap().settings.mouse_wheel_lines, 3);
        assert_eq!(
            with_user("ranma.set { mouse_wheel_lines = 7 }")
                .unwrap()
                .settings
                .mouse_wheel_lines,
            7
        );
        assert!(with_user("ranma.set { mouse_wheel_lines = 0 }").is_err());
        assert!(with_user("ranma.set { mouse_wheel_lines = 51 }").is_err());
    }

    #[test]
    fn hint_letters_and_patterns_are_read_strictly() {
        let cfg = with_user(
            r#"
            ranma.set { hint_alphabet = "arstneio", hint_urls = false }
            ranma.hint_pattern("c[0-9]+", { action = "paste" })
            ranma.hint_pattern("[0-9a-f]{7}", { action = function(e) end })
            "#,
        )
        .unwrap();
        assert_eq!(cfg.settings.hint_alphabet, "arstneio");
        assert!(!cfg.settings.hint_urls);
        assert!(matches!(cfg.hint_patterns[0].action, HintAction::Paste));
        assert!(matches!(cfg.hint_patterns[1].action, HintAction::Lua(_)));
        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        assert!(err(r#"ranma.set { hint_alphabet = "aa" }"#).contains("none twice"));
        assert!(err(r#"ranma.set { hint_alphabet = "AB" }"#).contains("lowercase"));
        assert!(err(r#"ranma.hint_pattern("(")"#).contains("hint_pattern"));
        assert!(err(r#"ranma.hint_pattern("x", { action = "fly" })"#).contains("expected"));
        assert!(err(r#"ranma.hint_pattern("x", { colour = "red" })"#).contains("unknown option"));
    }

    #[test]
    fn word_separators_are_a_setting_and_change_what_a_word_is() {
        use alacritty_terminal::index::{Column, Line, Point};
        use alacritty_terminal::vi_mode::ViMotion;
        let def = with_user("").unwrap().settings.word_separators;
        assert_eq!(def, alacritty_terminal::term::SEMANTIC_ESCAPE_CHARS);
        let cfg = with_user(r#"ranma.set { word_separators = " =" }"#).unwrap();
        assert_eq!(cfg.settings.word_separators, " =");
        assert!(with_user("ranma.set { word_separators = \"\\x01\" }").is_err());
        // What `w` does with each: by default the next word after `a` is
        // the `:`; with " =" `a:b` is one word and the next is the `=`.
        let word_end = |seps: &str| {
            let config = alacritty_terminal::term::Config {
                semantic_escape_chars: seps.to_string(),
                ..Default::default()
            };
            let mut term = alacritty_terminal::Term::new(
                config,
                &crate::pane::Size { cols: 20, rows: 2 },
                alacritty_terminal::event::VoidListener,
            );
            let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
            parser.advance(&mut term, b"a:b=c d");
            term.toggle_vi_mode();
            term.vi_goto_point(Point::new(Line(0), Column(0)));
            term.vi_motion(ViMotion::SemanticRight);
            term.vi_mode_cursor.point.column.0
        };
        assert_eq!(word_end(&def), 1, "the `:` ends `a`");
        assert_eq!(word_end(" ="), 3, "`a:b` is a word, then `=`");
    }

    #[test]
    fn copy_modes_keys_are_binds_of_their_own() {
        use crate::action::{CopyMotion, CopySelect};
        let key = |k: &str| k.parse::<Chord>().unwrap();
        let cfg = with_user("").unwrap();
        let act = |cfg: &Config, k: &str| match cfg.copy_binds.get(&key(k)).map(|b| &b.action) {
            Some(BindAction::Builtin(a)) => Some(a.clone()),
            _ => None,
        };
        // The defaults are the keys copy mode always had.
        assert_eq!(act(&cfg, "w"), Some(Action::CopyMove(CopyMotion::WordNext)));
        assert_eq!(
            act(&cfg, "shift+w"),
            Some(Action::CopyMove(CopyMotion::BigWordNext))
        );
        assert_eq!(
            act(&cfg, "ctrl+v"),
            Some(Action::CopySelect(CopySelect::Block))
        );
        assert_eq!(act(&cfg, "escape"), Some(Action::CopyExit));
        // Not WM mode's: `y` there is whatever the WM binds say.
        let wm_y = match cfg.binds.get(&key("y")).map(|b| &b.action) {
            Some(BindAction::Builtin(a)) => Some(a.clone()),
            _ => None,
        };
        assert_ne!(wm_y, act(&cfg, "y"));
        // Rebind, free one, or start from nothing.
        let cfg = with_user(
            r#"
            ranma.bind("x", "copy_exit", { mode = "copy" })
            ranma.unbind("q", { mode = "copy" })
            "#,
        )
        .unwrap();
        assert_eq!(act(&cfg, "x"), Some(Action::CopyExit));
        assert_eq!(act(&cfg, "q"), None);
        let cfg = with_user(r#"ranma.unbind_all({ mode = "copy" })"#).unwrap();
        assert!(cfg.copy_binds.is_empty());
        assert!(!cfg.binds.is_empty(), "WM mode's keys stay");
        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        assert!(err(r#"ranma.bind("x", "copy_exit", { mode = "wm" })"#).contains("\"copy\""));
        assert!(
            err(r#"ranma.bind("x y", "copy_exit", { mode = "copy" })"#).contains("one key each")
        );
        assert!(
            err(r#"ranma.bind("x", "copy_exit", { mode = "copy", global = true })"#)
                .contains("global")
        );
        assert!(
            err(r#"ranma.bind("x", "copy_move sideways", { mode = "copy" })"#)
                .contains("word_next")
        );
        // The actions read back as they are written.
        for a in [
            "copy_move bigword_end",
            "copy_page half_up",
            "copy_select line",
            "copy_search backward",
            "copy_prev",
        ] {
            assert_eq!(a.parse::<Action>().unwrap().to_string(), a);
        }
    }

    #[test]
    fn a_badge_piece_names_a_declared_owner() {
        let load = |src: &str| load_from(None, None, Some(src)).map_err(|e| format!("{e:#}"));
        // Declared after the titlebar names it, as a plugin may be.
        assert!(
            load(r#"ranma.titlebar { left = { "badge:ports" } } ranma.badge_owner("ports")"#)
                .is_ok()
        );
        // ranma.rule's badges are ranma's own, always declared.
        assert!(load(r#"ranma.titlebar { left = { "badge:rules" } }"#).is_ok());
        let err = load(r#"ranma.badge_owner("ports") ranma.titlebar { left = { "badge:prots" } }"#)
            .unwrap_err();
        assert!(
            err.contains("badge:prots") && err.contains("rules, ports"),
            "{err}"
        );
        let err = load(r#"ranma.badge_owner("a b")"#).unwrap_err();
        assert!(err.contains("one word"), "{err}");
        let err = load(r#"ranma.title_piece("badge:x", { text = "x" })"#).unwrap_err();
        assert!(err.contains("built in"), "{err}");
        // Declaring twice is a plugin sourced again, not a mistake.
        assert!(load(r#"ranma.badge_owner("p") ranma.badge_owner("p")"#).is_ok());
    }

    #[test]
    fn a_modules_fields_and_format_are_read_strictly() {
        let load = |src: &str| load_from(None, None, Some(src)).map_err(|e| format!("{e:#}"));
        let net = r#"ranma.module("net", { fields = { "down", "up" }, format = "{down} {up}", render = function() end })"#;
        assert!(load(net).is_ok());
        // A default format naming what the module does not offer.
        let err = load(&net.replace("{up}\"", "{upp}\"")).unwrap_err();
        assert!(
            err.contains("{upp}") && err.contains("{down}, {up}"),
            "{err}"
        );
        // The user's format, checked against the plugin's fields.
        let err = load(&format!(
            r#"{net} ranma.module("net", {{ format = "{{dwon}}" }})"#
        ))
        .unwrap_err();
        assert!(
            err.contains("{dwon}") && err.contains("{down}, {up}"),
            "{err}"
        );
        // Options on a module nobody defines.
        let err = load(r#"ranma.module("nett", { format = "{down}" })"#).unwrap_err();
        assert!(
            err.contains("nett") && err.contains("nobody defined"),
            "{err}"
        );
        // A text module has nothing to format.
        let err = load(
            r#"ranma.module("t", { render = function() end }) ranma.module("t", { format = "x" })"#,
        )
        .unwrap_err();
        assert!(err.contains("no fields"), "{err}");
        // An exec module's format, replaced: still its %s line.
        let cfg = load(r#"ranma.module("e", { exec = "true", interval = 5, format = "a %s" }) ranma.module("e", { format = "b %s" })"#)
            .unwrap();
        assert!(
            matches!(&cfg.modules["e"].kind, ModuleKind::Exec { format: Some(f), .. } if f == "b %s")
        );
        // Options without a format set nothing else apart, and still need a module.
        assert!(
            load(&format!(
                r#"{net} ranma.module("net", {{ style = "dim", priority = 5 }})"#
            ))
            .is_ok()
        );
        for (src, want) in [
            (
                r#"ranma.module("x", { format = "{a}", render = function() end })"#,
                "declare them",
            ),
            (
                r#"ranma.module("x", { fields = { "a" }, render = function() end })"#,
                "default format",
            ),
            (
                r#"ranma.module("x", { fields = {}, format = "", render = function() end })"#,
                "fields is empty",
            ),
            (
                r#"ranma.module("x", { fields = { "style" }, format = "", render = function() end })"#,
                "`style`",
            ),
            (
                r#"ranma.module("x", { fields = { "a b" }, format = "", render = function() end })"#,
                "`a b`",
            ),
            (
                r#"ranma.module("x", { fields = { "a" }, format = "{a}", exec = "true", interval = 1 })"#,
                "render module's",
            ),
        ] {
            let err = load(src).unwrap_err();
            assert!(err.contains(want), "{src}: {err}");
        }
    }

    #[test]
    fn title_pieces_are_read_strictly() {
        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        let ok = with_user(
            r#"
            ranma.title_piece("close", { text = "x", action = "close_pane", priority = 70, hover_style = "urgent" })
            ranma.title_piece("cwd", { render = function(p) return p:cwd() end, interval = 5 })
            ranma.titlebar { left = { "title", "cwd" }, right = { "close" } }
            ranma.profile("plain", { titlebar = { right = {} } })
            assert(ranma.has("titlebar"))
            "#,
        )
        .unwrap();
        let names = |v: &[TitleEntry]| -> Vec<String> {
            v.iter().flat_map(TitleEntry::names).cloned().collect()
        };
        let t = ok.titlebar.clone().unwrap();
        assert_eq!(names(&t.right), vec!["close"]);
        assert_eq!(ok.title_pieces["close"].priority, Some(70));
        assert!(matches!(
            ok.title_pieces["close"].click,
            Some(BindAction::Builtin(Action::ClosePane))
        ));
        // A profile carries its own row, over the base, and back.
        let mut ok = ok;
        ok.use_profile(Some("plain")).unwrap();
        assert_eq!(
            names(&ok.titlebar.as_ref().unwrap().right),
            Vec::<String>::new()
        );
        assert_eq!(
            names(&ok.titlebar.as_ref().unwrap().left),
            vec!["title", "cwd"]
        );
        ok.use_profile(None).unwrap();
        assert_eq!(names(&ok.titlebar.as_ref().unwrap().right), vec!["close"]);
        // A group: names and a style, in order, read as one pill.
        let g = with_user(
            r#"
            ranma.title_piece("a", { text = "a" })
            ranma.title_piece("b", { text = "b" })
            ranma.titlebar { right = { { "a", "b", style = "accent" } }, left = { { "title" } } }
            "#,
        )
        .unwrap()
        .titlebar
        .unwrap();
        assert_eq!(
            g.right,
            vec![TitleEntry::Group {
                pieces: vec!["a".into(), "b".into()],
                style: Some("accent".into()),
                priority: None
            }]
        );
        assert_eq!(
            g.left,
            vec![TitleEntry::Group {
                pieces: vec!["title".into()],
                style: None,
                priority: None
            }]
        );
        assert!(
            err(r#"ranma.titlebar { right = { { "title", colour = "x" } } }"#)
                .contains("not `colour`")
        );
        assert!(
            err(r#"ranma.titlebar { right = { { style = "x" } } }"#).contains("a piece at least")
        );
        assert!(
            err(r#"ranma.profile("p", { titlebar = { left = { { "title", x = "y" } } } })"#)
                .contains("not `x`")
        );
        assert!(err(r#"ranma.titlebar { right = { { "title" }, "title" } }"#).contains("twice"));

        assert!(
            err(r#"ranma.title_piece("x", { text = "a", colour = "red" })"#)
                .contains("unknown option `colour`")
        );
        assert!(
            err(r#"ranma.title_piece("x", { text = "a", render = function() end })"#)
                .contains("not both")
        );
        assert!(err(r#"ranma.title_piece("x", {})"#).contains("give render or text"));
        assert!(err(r#"ranma.title_piece("title", { text = "a" })"#).contains("built in"));
        assert!(
            err(r#"ranma.title_piece("x", { text = "a", interval = 2 })"#).contains("interval")
        );
        assert!(
            err(r#"ranma.title_piece("x", { text = "a", priority = 101 })"#).contains("0 to 100")
        );
        assert!(
            err(r#"ranma.title_piece("x", { text = "a", action = "fly" })"#).contains("action")
        );
        assert!(err(r#"ranma.titlebar { left = { "nope" } }"#).contains("unknown piece `nope`"));
        assert!(
            err(r#"ranma.titlebar { left = { "title" }, right = { "title" } }"#).contains("twice")
        );
        assert!(err(r#"ranma.titlebar { top = { "title" } }"#).contains("top"));
        assert!(
            err(r#"ranma.profile("p", { titlebar = { left = { "nope" } } })"#)
                .contains("ranma.profile(\"p\") titlebar: unknown piece")
        );
        // A piece may be defined after the call that names it.
        with_user(
            r#"
            ranma.titlebar { right = { "late" } }
            ranma.title_piece("late", { text = "!" })
            "#,
        )
        .unwrap();
    }

    #[test]
    fn ranma_has_names_a_capability_and_nothing_else() {
        with_user(
            r#"
            assert(ranma.has("module.nested"))
            assert(ranma.has("hook.before_close"))
            assert(ranma.has("latch.tap"))
            assert(ranma.has("nope") == false)
            "#,
        )
        .unwrap();
        // A hook capability names an event this build has.
        for c in CAPABILITIES.iter().filter_map(|c| c.strip_prefix("hook.")) {
            assert!(EVENTS.iter().any(|(n, _)| *n == c), "no event `{c}`");
        }
        // CONFIG.md's table is the list a plugin author reads.
        let doc = include_str!("../doc/CONFIG.md");
        for c in CAPABILITIES {
            assert!(doc.contains(&format!("| `{c}` |")), "CONFIG.md lacks `{c}`");
        }
    }

    #[test]
    fn a_profile_overlays_the_base_and_goes_back_exactly() {
        let mut cfg = with_user(
            r#"
            ranma.set { layout = "master", mouse = "hover" }
            ranma.profile("mobile", {
              set = { layout = "dwindle", wm_mode = { hint = false } },
              bar = { center = {}, right = { "mode" } },
            })
            "#,
        )
        .unwrap();
        let (settings, bar) = (cfg.settings.clone(), cfg.bar.clone());
        assert_eq!(cfg.profile, None);
        cfg.use_profile(Some("mobile")).unwrap();
        assert_eq!(cfg.settings.layout, Layout::Dwindle);
        assert_eq!(cfg.settings.wm_mode_hint, None);
        assert_eq!(
            cfg.settings.mouse,
            MouseMode::Hover,
            "what it does not name stays"
        );
        assert!(cfg.bar.center.is_empty());
        assert_eq!(names(&cfg.bar.right), vec!["mode".to_string()]);
        assert_eq!(cfg.bar.left, bar.left, "a side it does not name stays");
        assert_eq!(cfg.profile.as_deref(), Some("mobile"));
        cfg.use_profile(None).unwrap();
        assert_eq!(cfg.settings, settings);
        assert_eq!(cfg.bar, bar);
        assert_eq!(cfg.profile, None);
        let e = cfg.use_profile(Some("tablet")).unwrap_err();
        assert!(
            e.contains("no profile `tablet`") && e.contains("mobile"),
            "{e}"
        );
        assert_eq!(cfg.settings, settings, "a failed switch changes nothing");
    }

    #[test]
    fn a_later_profile_of_the_same_name_wins_and_keeps_what_it_declared() {
        let cfg = with_user(
            r#"
            ranma.profile("p", { set = { layout = "master" } })
            ranma.profile("p", { bar = { right = { "mode" } }, theme = { border = { style = "none" } } })
            "#,
        )
        .unwrap();
        let e = &cfg.profile_entries;
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].name, "p");
        assert_eq!(e[0].line, Some(3), "the second declaration's");
        assert_eq!(e[0].declared["bar"]["right"][0], "mode");
        assert_eq!(e[0].declared["theme"]["border"]["style"], "none");
        assert!(e[0].declared.get("set").is_none(), "nothing of the first");
    }

    #[test]
    fn a_profiles_theme_can_be_built_over_another_theme_file() {
        let dir = config_tree(
            "profile-base",
            &[
                ("themes/red.toml", "[colors]\nborder_active = \"#ff0000\"\n"),
                (
                    "init.lua",
                    r#"ranma.profile("r", { theme = { base = "red", bar = { position = "hidden" } } })"#,
                ),
            ],
        );
        let mut cfg = load_dir(Some(&dir), None).unwrap();
        let red = crate::theme::Color::Rgb(0xff, 0, 0);
        let base = cfg.theme.colors.border_active;
        assert_ne!(base, red);
        cfg.use_profile(Some("r")).unwrap();
        assert_eq!(cfg.theme.colors.border_active, red, "the file it names");
        assert_eq!(
            cfg.profile_entries[0].declared["theme"]["base"], "red",
            "said as declared"
        );
        cfg.use_profile(None).unwrap();
        assert_eq!(cfg.theme.colors.border_active, base, "and back");
        for (src, needle) in [
            (
                r#"ranma.profile("r", { theme = { base = "nope" } })"#,
                "nope",
            ),
            (
                r#"ranma.profile("r", { theme = { base = 3 } })"#,
                "theme.base must be a theme's name",
            ),
            (
                r#"ranma.profile("r", { set = { theme = "red" } })"#,
                "theme = { base",
            ),
        ] {
            std::fs::write(dir.join("init.lua"), src).unwrap();
            let Err(e) = load_dir(Some(&dir), None) else {
                panic!("{src} loaded");
            };
            let e = format!("{e:#}");
            assert!(e.contains(needle), "{src}: {e}");
        }
    }

    /// A role is a reference into the theme, and themes are swapped: one the
    /// theme in use lacks loads, drawn as normal, and one warning names the
    /// theme, the roles and who used them (card c486). Checked against the
    /// theme in force once the profile's setup has run, not at the call.
    #[test]
    fn a_role_the_theme_lacks_loads_and_is_said_once() {
        let dir = config_tree(
            "roles-missing",
            &[
                (
                    "themes/plain.toml",
                    "[colors]\nborder_active = \"#ff0000\"\n",
                ),
                (
                    "themes/rich.toml",
                    "[roles.where]\nfg = \"#eeeeee\"\n[roles.time]\nfg = \"#dddddd\"\n[roles.sys]\nfg = \"#cccccc\"\n[roles.lit]\nfg = \"#bbbbbb\"\n",
                ),
                (
                    "init.lua",
                    r#"
                    ranma.set { theme = "plain" }
                    ranma.module("clock", { style = "time", render = function() return "12:00" end })
                    ranma.module("session", { style = "where" })
                    ranma.module("title", { style = "where" })
                    ranma.module("workspaces", { hover_style = "lit" })
                    ranma.module("hidden", { style = "nope", render = function() return "" end })
                    ranma.bar {
                      left = { "clock", "session", "title" },
                      center = { "workspaces" },
                      right = { { "cpu", "mem", style = "sys" } },
                    }
                    ranma.title_piece("dir", { text = "d", style = "where", hover_style = "accent" })
                    ranma.titlebar { left = { "title" }, center = { "dir" }, right = {} }
                    ranma.profile("rich", { setup = function() ranma.set { theme = "rich" } end })
                    "#,
                ),
            ],
        );
        let mut cfg = load_dir(Some(&dir), None).unwrap();
        assert_eq!(cfg.theme.name, "plain", "the switch went through");
        let missing = cfg.missing_roles();
        let roles: Vec<&str> = missing.iter().map(|(r, _)| r.as_str()).collect();
        assert_eq!(
            roles,
            ["time", "where", "lit", "sys"],
            "a module not shown is not said"
        );
        assert_eq!(
            cfg.role_warning().unwrap(),
            "theme plain has no `[roles.time]`, `[roles.where]`, `[roles.lit]`, `[roles.sys]`: clock, session, title, piece dir, workspaces (hover), group cpu… drawn as normal"
        );
        // With what to do: the file, what a role holds, an example.
        let fix = cfg.role_fix(Some(Path::new("/c"))).unwrap();
        assert_eq!(
            fix,
            "add them to /c/themes/plain.toml, each with any of fg (text colour), bg (ground), styles (bold, italic, underline...). Example: [roles.time] fg = \"#7aa2f7\" styles = [\"bold\"]"
        );
        let plain = std::mem::replace(&mut cfg.theme.name, theme::DEFAULT_THEME_NAME.into());
        assert!(
            cfg.role_fix(Some(Path::new("/c")))
                .unwrap()
                .starts_with("default is built in: make /c/themes/mine.toml with inherits = \"default\" and add them there"),
        );
        cfg.theme.name = plain;
        // The profile's setup sets a theme with them: the check is against
        // that one, though every ranma.module ran before it.
        let rich = load_dir_as(Some(&dir), None, Some("rich")).unwrap();
        assert_eq!(rich.theme.name, "rich");
        assert_eq!(rich.role_warning(), None);
        assert_eq!(rich.role_fix(None), None);
        // Asked of another theme, as choose_theme's rows ask.
        assert!(cfg.missing_roles_in(&rich.theme).is_empty());
        // Strictness stays for everything else: an unknown option is still
        // an error naming the offender.
        std::fs::write(
            dir.join("init.lua"),
            r#"ranma.module("clock", { stlye = "time" })"#,
        )
        .unwrap();
        let e = format!("{:#}", load_dir(Some(&dir), None).unwrap_err());
        assert!(e.contains("stlye"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What the profile in use sets, for the settings panel (card c485):
    /// its `set`, its setup's `ranma.set`s, and its theme keys, a
    /// `theme.base` as the `theme` setting. None while no profile is in use.
    #[test]
    fn the_profile_in_use_says_what_it_sets() {
        let dir = config_tree(
            "profile-layer",
            &[
                ("themes/red.toml", "[colors]\nborder_active = \"#ff0000\"\n"),
                (
                    "init.lua",
                    r#"
                    ranma.profile("main", {
                      set = { mouse_wheel_lines = 7 },
                      setup = function() ranma.set { theme = "red", buffers_kept = 9 } end,
                    })
                    ranma.profile("frame", { theme = { base = "red", gaps = { inner = 2 } } })
                    "#,
                ),
            ],
        );
        let layer = |c: &Config| c.values.0.borrow().layers.profile.clone();
        let mut cfg = load_dir(Some(&dir), None).unwrap();
        assert_eq!(layer(&cfg), None);
        cfg.use_profile(Some("frame")).unwrap();
        let l = layer(&cfg).unwrap();
        assert_eq!(l.name, "frame");
        assert_eq!(l.set.get("theme").and_then(|v| v.as_str()), Some("red"));
        assert_eq!(
            crate::options::get(&l.theme, "gaps.inner"),
            Some(&toml::Value::Integer(2))
        );
        cfg.use_profile(None).unwrap();
        assert_eq!(layer(&cfg), None);
        // A setup's ranma.set is recorded in the load made for it, and is
        // not the file's: the panel goes on reading init.lua's values.
        let main = Config::in_profile_from(
            load_dir(Some(&dir), None).unwrap(),
            Some(&dir),
            None,
            "main",
        );
        assert_eq!(main.theme.name, "red");
        let l = layer(&main).unwrap();
        assert_eq!(l.name, "main");
        assert_eq!(l.set.get("theme").and_then(|v| v.as_str()), Some("red"));
        assert_eq!(l.set.get("buffers_kept"), Some(&toml::Value::Integer(9)));
        assert_eq!(
            l.set.get("mouse_wheel_lines"),
            Some(&toml::Value::Integer(7))
        );
        assert!(
            main.values
                .0
                .borrow()
                .layers
                .file_set
                .get("buffers_kept")
                .is_none_or(|v| v != &toml::Value::Integer(9))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A profile's theme is checked at the ranma.profile call, so a caller
    /// that loads profiles from files (profiles.ranma) catches a bad one
    /// there and loads the rest, where an error at the end of the load took
    /// the whole configuration with it.
    #[test]
    fn a_bad_profile_theme_is_an_error_at_the_call() {
        let cfg = with_user(
            r#"
            local ok, err = pcall(function()
              ranma.profile("bad", { theme = { border = { nope = 1 } } })
            end)
            assert(not ok and tostring(err):find("nope"), tostring(err))
            ok, err = pcall(function() ranma.profile("far", { theme = { base = "nosuch" } }) end)
            assert(not ok and tostring(err):find("nosuch"), tostring(err))
            ranma.profile("good", { theme = { border = { style = "none" } } })
            "#,
        )
        .unwrap();
        let names: Vec<&str> = cfg
            .profile_entries
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, ["good"]);
    }

    #[test]
    fn a_profiles_setup_runs_last_in_a_load_made_for_it() {
        let src = r#"
            ranma.set { layout = "master" }
            ranma.bind("f5", "equalize")
            local def = {
              set = { mouse = "hover" },
              setup = function()
                ranma.bind("f5", "help")
                ranma.set { layout = "dwindle" }
              end,
            }
            ranma.profile("p", def)
            assert(def.setup, "the caller's table is left as it was")
            ranma.profile("plain", {})
        "#;
        let cfg = load_from(None, None, Some(src)).unwrap();
        assert_eq!(
            bound(&cfg, "f5").as_deref(),
            Some("equalize"),
            "no profile: no setup"
        );
        assert_eq!(cfg.settings.layout, Layout::Master);
        assert!(cfg.profile_reloads(Some("p")));
        assert!(!cfg.profile_reloads(Some("plain")) && !cfg.profile_reloads(None));
        let p = cfg.profile_entries.iter().find(|e| e.name == "p").unwrap();
        assert!(p.reloads && p.declared.get("setup").is_none(), "{p:?}");
        let mut cfg = load_from_as(None, None, Some(src), Some("p")).unwrap();
        assert_eq!(
            bound(&cfg, "f5").as_deref(),
            Some("help"),
            "setup has the last word"
        );
        assert_eq!(cfg.settings.layout, Layout::Dwindle);
        cfg.use_profile(Some("p")).unwrap();
        assert_eq!(
            cfg.settings.mouse,
            MouseMode::Hover,
            "and its overlay goes on top"
        );
        let plain = load_from_as(None, None, Some(src), Some("plain")).unwrap();
        assert_eq!(
            bound(&plain, "f5").as_deref(),
            Some("equalize"),
            "no setup to run"
        );
        for (body, needle) in [
            (
                "setup = function() error('boom') end",
                "ranma.profile(\"p\") setup",
            ),
            (
                "setup = function() ranma.use_profile(nil) end",
                "not at config load",
            ),
            ("setup = 3", "setup must be a function (got integer)"),
        ] {
            let src = format!("ranma.profile('p', {{ {body} }})");
            let e = load_from_as(None, None, Some(&src), Some("p"))
                .err()
                .map(|e| format!("{e:#}"))
                .unwrap_or_default();
            assert!(e.contains(needle), "{body}: {e}");
        }
        assert!(
            load_from(
                None,
                None,
                Some("ranma.profile('p', { setup = function() error('boom') end })")
            )
            .is_ok(),
            "a setup is run only for its own profile"
        );
    }

    /// The mobile view is mobile.ranma's, which the default hako setup
    /// installs (DESIGN.md, "The mobile view becomes a plugin ranma carries"):
    /// the built-in defaults define no toolbar and no profile of their own,
    /// so the plugin's are the only ones and `enabled = false` leaves none.
    #[test]
    fn the_defaults_leave_the_mobile_view_to_its_plugin() {
        let mut cfg = with_user("").unwrap();
        assert!(cfg.toolbars.is_empty());
        assert!(cfg.toolbars_shown.is_empty());
        assert_eq!(cfg.profile, None);
        assert_eq!(cfg.bar.size, crate::toolbar::Size::Normal);
        let e = cfg.use_profile(Some("mobile")).unwrap_err();
        assert!(e.contains("no profile `mobile`"), "{e}");
    }

    /// The plugin falls back to `send esc` without the keyboard action, so
    /// the capability must say this build has it.
    #[test]
    fn the_keyboard_action_is_a_capability() {
        let cfg = with_user(
            r#"assert(ranma.has("action.keyboard"))
               ranma.toolbar("t", { buttons = { { "⌨", "keyboard" } } })"#,
        )
        .unwrap();
        assert!(cfg.toolbar("t").is_some());
    }

    #[test]
    fn a_toolbar_is_parsed_strictly() {
        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        let ok = with_user(
            r#"ranma.toolbar("t", { position = "top", size = "large", show = true,
                 buttons = { { "+", "new_pane", text = "new" }, { "f", function() end } } })"#,
        )
        .unwrap();
        let t = ok.toolbar("t").unwrap();
        assert_eq!(t.position, crate::toolbar::Position::Top);
        assert_eq!(t.buttons.len(), 2);
        assert_eq!(t.buttons[0].label.text.as_deref(), Some("new"));
        assert_eq!(ok.toolbars_shown, vec!["t".to_string()]);
        assert!(err(r#"ranma.toolbar("t", { buttons = {}, colour = 1 })"#).contains("colour"));
        assert!(
            err(r#"ranma.toolbar("t", { position = "left", buttons = { { "+", "new_pane" } } })"#)
                .contains("top, bottom or beside")
        );
        assert!(
            err(r#"ranma.toolbar("t", { buttons = { { "+", "new_pnae" } } })"#)
                .contains("new_pnae")
        );
        assert!(
            err(r#"ranma.toolbar("t", { buttons = { { "+" } } })"#)
                .contains("needs a label and an action")
        );
        assert!(
            err(r#"ranma.toolbar("t", { buttons = { { "+", "new_pane", colour = "x" } } })"#)
                .contains("colour")
        );
        assert!(err(r#"ranma.toolbar("t", { buttons = {} })"#).contains("empty"));
        assert!(
            err(r#"ranma.profile("m", { toolbars = { "nope" } })"#)
                .contains("unknown toolbar `nope`")
        );
        assert!(err(r#"ranma.bar { size = "huge" }"#).contains("huge"));
    }

    #[test]
    fn toolbars_show_and_hide_and_a_profile_brings_its_own() {
        let mut cfg = with_user(
            r#"ranma.toolbar("a", { buttons = { { "a", "help" } } })
               ranma.toolbar("b", { show = true, buttons = { { "b", "help" } } })
               ranma.profile("p", { toolbars = { "b", "a" } })"#,
        )
        .unwrap();
        assert_eq!(cfg.toolbars_shown, vec!["b".to_string()]);
        cfg.show_toolbar("a", None).unwrap();
        assert_eq!(
            cfg.toolbars_shown,
            vec!["a".to_string(), "b".to_string()],
            "in definition order"
        );
        cfg.show_toolbar("b", Some(false)).unwrap();
        assert_eq!(cfg.toolbars_shown, vec!["a".to_string()]);
        assert!(
            cfg.show_toolbar("c", None)
                .unwrap_err()
                .contains("no toolbar `c`")
        );
        cfg.use_profile(Some("p")).unwrap();
        assert_eq!(cfg.toolbars_shown, vec!["a".to_string(), "b".to_string()]);
        cfg.use_profile(None).unwrap();
        assert_eq!(
            cfg.toolbars_shown,
            vec!["b".to_string()],
            "the base's, not what was toggled"
        );
    }

    #[test]
    fn a_profile_is_parsed_as_strictly_as_the_base() {
        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        assert!(err(r#"ranma.profile("m", { toolbar = {} })"#).contains("toolbar"));
        assert!(err(r#"ranma.profile("m", { set = { layuot = "dwindle" } })"#).contains("layuot"));
        assert!(
            err(r#"ranma.profile("m", { set = { master_ratio = 2 } })"#)
                .contains(r#"ranma.profile("m") set: master_ratio"#)
        );
        assert!(err(r#"ranma.profile("m", { set = { theme = "x" } })"#).contains("theme"));
        assert!(err(r#"ranma.profile("m", { bar = { left = { "nope" } } })"#).contains("`nope`"));
        assert!(
            err(r#"ranma.use_profile("m")"#).contains("only works inside"),
            "switching is for run time"
        );
    }

    fn builtin(cfg: &Config, keys: &str) -> Option<Action> {
        match &cfg.binds.get(&keys.parse().unwrap())?.action {
            BindAction::Builtin(a) => Some(a.clone()),
            BindAction::Lua(_) | BindAction::Folder(_) => None,
        }
    }

    #[test]
    fn folders_hold_keys_in_any_order_and_nest() {
        let cfg = with_user(
            r#"
            ranma.bind("g s", "exec lazygit", { desc = "status" })
            ranma.bind("g", { folder = "git", group = "tools" })
            ranma.bind("g b", { folder = "branches" })
            ranma.bind("g b n", function() end, { desc = "new" })
            ranma.bind("g b d", "exec git branch -d")
            ranma.unbind("g b d")
            ranma.bind("h", function() end, { desc = "history", group = "plugins" })
            "#,
        )
        .unwrap();
        let g: Chord = "g".parse().unwrap();
        let git = cfg.binds[&g].folder().unwrap();
        assert_eq!(git.name, "git");
        assert_eq!(cfg.binds[&g].group.as_deref(), Some("tools"));
        assert_eq!(git.binds.len(), 2, "s and b");
        let path: Vec<Chord> = ["g", "b"].iter().map(|k| k.parse().unwrap()).collect();
        let branches = folder_binds(&cfg.binds, &path).unwrap();
        assert_eq!(branches.len(), 1, "d was unbound");
        // After the groups the default folders name (ranma, panes).
        assert!(
            cfg.group_order
                .ends_with(&["tools".into(), "plugins".into()])
        );
        assert!(
            !cfg.binds[&g].exits_mode,
            "opening a folder stays in WM mode"
        );
    }

    /// The defaults bind keys inside their folders (`x`, `y`); a user's own
    /// bind on the folder's key, or an unbind of it, takes those keys with it
    /// instead of leaving them in a folder that no longer exists.
    #[test]
    fn a_default_folder_key_can_be_rebound_or_unbound() {
        let x: Chord = "x".parse().unwrap();
        let y: Chord = "y".parse().unwrap();
        let cfg = with_user(r#"ranma.bind("y", "detach") ranma.unbind("x")"#).unwrap();
        assert_eq!(builtin(&cfg, "y"), Some(Action::Detach));
        assert!(!cfg.binds.contains_key(&x));
        // A folder of the user's own on the key keeps the defaults' keys in
        // it; unbinding the key first starts it empty.
        let cfg = with_user(r#"ranma.bind("y", { folder = "mine" }) ranma.bind("y n", "detach")"#)
            .unwrap();
        let mine = cfg.binds[&y].folder().unwrap();
        // The four layout keys, the 23 workspace keys, and the one added.
        assert_eq!((mine.name.as_str(), mine.binds.len()), ("mine", 28));
        let cfg = with_user(
            r#"ranma.unbind("y") ranma.bind("y", { folder = "mine" }) ranma.bind("y n", "detach")"#,
        )
        .unwrap();
        assert_eq!(cfg.binds[&y].folder().unwrap().binds.len(), 1);
        // Inside a folder too: "x c" rebound as a key drops nothing else.
        let cfg = with_user(r#"ranma.bind("x c", "detach")"#).unwrap();
        assert_eq!(cfg.binds[&x].folder().unwrap().binds.len(), 14);
    }

    #[test]
    fn folders_and_groups_are_parsed_strictly() {
        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        assert!(
            err(r#"ranma.bind("z", { folder = "scratch" })"#)
                .contains(r#"folder "scratch" on z has no keys"#)
        );
        assert!(
            err(r#"ranma.bind("g", "detach") ranma.bind("g s", "detach")"#)
                .contains("`g` is not a folder")
        );
        assert!(
            err(r#"ranma.bind("g s", "detach")"#).contains("`g` is not a folder"),
            "a folder never declared"
        );
        assert!(err(r#"ranma.bind("g", { folder = "git", desc = "x" })"#).contains("not `desc`"));
        assert!(
            err(r#"ranma.bind("g", { folder = "git" }, { exit = true })"#)
                .contains("unknown option `exit` (expected group)")
        );
        assert!(err(r#"ranma.bind("g", { group = "git" })"#).contains("{ folder = NAME }"));
        assert!(
            err(r#"ranma.bind("g", { folder = "git" }) ranma.bind("g backspace", "detach")"#)
                .contains("backspace goes up a level")
        );
        assert!(
            err(r#"ranma.bind("g", { folder = "git" }) ranma.bind("g s", "detach", { global = true })"#)
                .contains("cannot be global")
        );
        assert!(
            err(r#"ranma.bind("h", "detach", { group = "a name far too long" })"#)
                .contains("1 to 16 cells")
        );
        assert!(err(r#"ranma.bind("h", "detach", { group = 3 })"#).contains("must be a string"));
        assert!(
            err(r#"ranma.mode("m", { binds = { ["a b"] = "detach" } })"#)
                .contains("keys inside a folder are bound with ranma.bind")
        );
        assert!(
            err(r#"ranma.mode("m", { cursor = "beam", binds = {} })"#)
                .contains("cursor must be one of block, bar, underline, not `beam`")
        );
        assert!(
            err(r#"ranma.mode("m", { cursor = true, binds = {} })"#)
                .contains("`cursor` cannot be boolean")
        );
        assert!(
            err(r#"ranma.mode("m", { pass = "some", binds = {} })"#)
                .contains(r#"pass must be true, false or "modified", not `some`"#)
        );
        assert!(
            err(r#"ranma.mode("m", { pass = 1, binds = {} })"#)
                .contains("`pass` cannot be integer")
        );
    }

    #[test]
    fn defaults_load_and_mirror_the_hyprland_keymap() {
        let cfg = load_from(None, None, None).unwrap();
        assert_eq!(cfg.settings.leader, "ctrl+b".parse().unwrap());
        assert_eq!(cfg.settings.layout, Layout::Dwindle);
        assert_eq!(builtin(&cfg, "t"), Some(Action::NewPane));
        assert_eq!(builtin(&cfg, "left"), Some(Action::Focus(Dir::Left)));
        assert_eq!(builtin(&cfg, "shift+up"), Some(Action::Resize(Dir::Up, 3)));
        assert_eq!(
            builtin(&cfg, "0"),
            Some(Action::Workspace(WorkspaceTarget::Index(10)))
        );
        assert_eq!(builtin(&cfg, "backspace"), Some(Action::SessionSwitcher));
        assert_eq!(builtin(&cfg, "shift+s"), Some(Action::ServerSwitcher));
        assert_eq!(builtin(&cfg, "?"), Some(Action::Help));
        assert_eq!(builtin(&cfg, ":"), Some(Action::CommandPalette));
        // Alt+S: the scratchpad outside WM mode, sending the pane there inside it.
        assert_eq!(builtin(&cfg, "alt+s"), Some(Action::MoveToScratchpad));
        match &cfg.global_binds[&"alt+s".parse().unwrap()].action {
            BindAction::Builtin(a) => assert_eq!(*a, Action::ScratchpadToggle),
            _ => panic!("alt+s is a builtin"),
        }
        assert_eq!(
            builtin(&cfg, "m"),
            Some(Action::MoveWorkspaceToSession(None))
        );
        assert!(cfg.binds[&"t".parse().unwrap()].exits_mode);
        assert!(!cfg.binds[&"left".parse().unwrap()].exits_mode);
        // Everything ranma has gets a key, the rare ones in folders.
        assert_eq!(builtin(&cfg, "p"), Some(Action::Settings));
        assert_eq!(builtin(&cfg, "i"), Some(Action::DisplayPanes));
        assert_eq!(builtin(&cfg, ";"), Some(Action::FocusLast));
        assert_eq!(
            builtin(&cfg, "l"),
            Some(Action::Workspace(WorkspaceTarget::Last))
        );
        assert_eq!(builtin(&cfg, "]"), Some(Action::PasteBuffer(1)));
        assert_eq!(builtin(&cfg, "shift+v"), Some(Action::ChooseBuffer));
        let inside = |folder: &str, key: &str| {
            let path = [folder.parse().unwrap()];
            match &folder_binds(&cfg.binds, &path).unwrap()[&key.parse().unwrap()].action {
                BindAction::Builtin(a) => a.clone(),
                _ => panic!("{folder} {key} is a builtin"),
            }
        };
        assert_eq!(inside("x", "a"), Action::SyncToggle);
        assert_eq!(inside("x", "shift+a"), Action::SyncClear);
        assert_eq!(inside("x", "r"), Action::RespawnPane);
        assert_eq!(inside("x", "c"), Action::Snap(crate::action::Snap::Center));
        assert_eq!(inside("y", "s"), Action::SaveLayout(None));
        assert!(!cfg.binds.contains_key(&"a".parse().unwrap()));
    }

    #[test]
    fn user_config_overrides_and_extends() {
        let cfg = with_user(
            r#"
            ranma.set { leader = "ctrl+a", wm_mode = { sticky = false } }
            ranma.bind("t", "exec nvim")
            ranma.unbind("q")
            ranma.bind("x", function() end, { exit = true })
            ranma.on("pane_open", function(ev) end)
            "#,
        )
        .unwrap();
        assert_eq!(cfg.settings.leader, "ctrl+a".parse().unwrap());
        assert!(!cfg.settings.wm_mode_sticky);
        assert_eq!(builtin(&cfg, "t"), Some(Action::Exec("nvim".into())));
        assert!(!cfg.binds.contains_key(&"q".parse().unwrap()));
        let x = &cfg.binds[&"x".parse().unwrap()];
        assert!(matches!(x.action, BindAction::Lua(_)) && x.exits_mode);
        assert_eq!(cfg.hooks[&Event::PaneOpen].len(), 1);
    }

    #[test]
    fn an_explicit_exit_is_kept_apart_from_the_default() {
        let cfg = with_user(
            r#"
            ranma.set { wm_mode = { sticky = false } }
            ranma.bind("shift+left", "resize left", { exit = false })
            ranma.bind("t", "new_pane", { exit = true })
            "#,
        )
        .unwrap();
        let b = |k: &str| &cfg.binds[&k.parse().unwrap()];
        assert_eq!(
            (b("shift+left").exit, b("shift+left").exits_mode),
            (Some(false), false)
        );
        assert_eq!(b("t").exit, Some(true));
        assert_eq!(
            b("q").exit,
            None,
            "unset: the action's default and sticky decide"
        );
    }

    #[test]
    fn unbind_all_starts_from_nothing() {
        let cfg = with_user("ranma.unbind_all(); ranma.bind('t', 'new_pane')").unwrap();
        assert_eq!(cfg.binds.len(), 1);
    }

    #[test]
    fn errors_name_the_problem_and_the_line() {
        let err = format!(
            "{:#}",
            with_user("\n\nranma.bind('t', 'new_pain')").unwrap_err()
        );
        assert!(err.contains("new_pain") && err.contains(":3:"), "{err}");

        let err = format!(
            "{:#}",
            with_user("ranma.set { leeder = 'ctrl+a' }").unwrap_err()
        );
        assert!(err.contains("leeder"), "{err}");

        let err = format!(
            "{:#}",
            with_user("ranma.bind('ctlr+x', 'quit')").unwrap_err()
        );
        assert!(err.contains("ctlr"), "{err}");

        let err = format!(
            "{:#}",
            with_user("ranma.on('pane_opne', function() end)").unwrap_err()
        );
        assert!(err.contains("pane_opne"), "{err}");

        let err = format!(
            "{:#}",
            with_user("ranma.bind('x', 'quit', { exti = true })").unwrap_err()
        );
        assert!(err.contains("exti"), "{err}");

        let err = format!(
            "{:#}",
            with_user("ranma.set { theme = 'nope' }").unwrap_err()
        );
        assert!(err.contains("nope"), "{err}");
    }

    /// Every strict refusal names what it refused and who refused it, so a
    /// typo in a config is found from the message alone.
    #[test]
    fn refusals_name_the_offender() {
        for (src, needles) in [
            (
                "ranma.set { layout = 'spiral' }",
                &["unknown layout `spiral`"][..],
            ),
            ("ranma.set { leader = 'ctrl+qq' }", &["leader `ctrl+qq`"]),
            (
                "ranma.set { outer_leader = 'hyper+x' }",
                &["outer_leader `hyper+x`"],
            ),
            ("ranma.unbind('ctlr+q')", &["ranma.unbind: key `ctlr+q`"]),
            (
                "ranma.unbind('ctlr+q', { mode = 'copy' })",
                &["ranma.unbind: key `ctlr+q`"],
            ),
            (
                "ranma.mouse('triple@pane', 'close_pane')",
                &["ranma.mouse:", "triple"],
            ),
            (
                "ranma.mouse('double@border', 'fly')",
                &["ranma.mouse: `fly`"],
            ),
            ("ranma.json.encode(function() end)", &["ranma.json.encode"]),
            (
                "ranma.toolbar('t', { position = 'left', buttons = {} })",
                &["ranma.toolbar(\"t\")", "top, bottom or beside"],
            ),
            (
                "ranma.toolbar('t', { size = 'huge', buttons = {} })",
                &["ranma.toolbar(\"t\")", "normal or large"],
            ),
            (
                "ranma.toolbar('t', { show = true })",
                &["`buttons` is required"],
            ),
        ] {
            let err = format!("{:#}", with_user(src).unwrap_err());
            for n in needles {
                assert!(err.contains(n), "{src}: {n:?} not in {err}");
            }
        }
    }

    /// Declared again, a toolbar is replaced, and whether it shows is the
    /// later word's.
    #[test]
    fn a_toolbar_declared_again_replaces_the_first() {
        let cfg = with_user(
            r#"ranma.toolbar("t", { show = true, buttons = { { "+", "new_pane" } } })
               ranma.toolbar("t", { buttons = { { "x", "close_pane" }, { "+", "new_pane" } } })"#,
        )
        .unwrap();
        assert_eq!(cfg.toolbars.len(), 1);
        assert_eq!(cfg.toolbars[0].0, "t");
        assert!(cfg.toolbars_shown.is_empty(), "{:?}", cfg.toolbars_shown);
    }

    #[test]
    fn global_binds_are_separate_and_alt_arrows_are_default() {
        let cfg = load_from(None, None, None).unwrap();
        let alt_left = "alt+left".parse().unwrap();
        assert!(cfg.global_binds.contains_key(&alt_left));
        // The same chord means something else in each table: focus outside WM
        // mode, open a pane on that side inside it.
        assert_eq!(
            builtin(&cfg, "alt+left"),
            Some(Action::NewPaneAt(Dir::Left))
        );
        assert_eq!(builtin(&cfg, "return"), Some(Action::ExitMode));
        assert_eq!(
            builtin(&cfg, "alt+3"),
            Some(Action::MoveToWorkspace(WorkspaceTarget::Index(3)))
        );
        assert!(builtin(&cfg, "shift+3").is_none());
        // Alt+Shift+digit arrives as Alt+<symbol>; US and ABNT2 symbols are bound.
        for (sym, n) in [("!", 1), ("@", 2), ("^", 6), ("¨", 6), (")", 10)] {
            let chord: crate::keys::Chord = format!("alt+{sym}").parse().unwrap();
            assert!(
                matches!(
                    cfg.global_binds[&chord].action,
                    BindAction::Builtin(Action::MoveToWorkspace(WorkspaceTarget::Index(m))) if m == n
                ),
                "{sym}"
            );
        }
        assert!(matches!(
            cfg.global_binds[&"alt+shift+left".parse().unwrap()].action,
            BindAction::Builtin(Action::Move(Dir::Left))
        ));
        // Bare Alt+digit (global) goes to the workspace; in WM mode it moves the pane.
        let alt3 = "alt+3".parse().unwrap();
        assert!(matches!(
            cfg.global_binds[&alt3].action,
            BindAction::Builtin(Action::Workspace(WorkspaceTarget::Index(3)))
        ));
        assert!(matches!(
            cfg.global_binds[&"alt+0".parse().unwrap()].action,
            BindAction::Builtin(Action::Workspace(WorkspaceTarget::Index(10)))
        ));
        assert_eq!(cfg.settings.mouse, MouseMode::Click);

        let cfg = with_user("ranma.unbind('alt+left'); ranma.set { mouse = 'hover' }").unwrap();
        assert!(!cfg.global_binds.contains_key(&alt_left));
        assert!(!cfg.binds.contains_key(&alt_left));
        assert_eq!(cfg.settings.mouse, MouseMode::Hover);

        let err = format!(
            "{:#}",
            with_user("ranma.bind('ctrl+b', 'quit', { global = true })").unwrap_err()
        );
        assert!(err.contains("leader"), "{err}");
        let err = format!(
            "{:#}",
            with_user("ranma.bind('x', 'quit', { global = 1 })").unwrap_err()
        );
        assert!(err.contains("true or false"), "{err}");
        let err = format!(
            "{:#}",
            with_user("ranma.set { mouse = 'always' }").unwrap_err()
        );
        assert!(err.contains("always"), "{err}");
    }

    /// The `separator` module (card c499): built in, listed any number of
    /// times on a side and in a group, and taking only its text, strictly.
    #[test]
    fn the_separator_module_is_built_in_and_takes_only_its_text() {
        let cfg = with_user(
            r#"ranma.bar { left = { "mode", "separator", "workspaces", "separator", { "panes", "separator", "title" } } }"#,
        )
        .unwrap();
        assert_eq!(
            names(&cfg.bar.left),
            [
                "mode",
                "separator",
                "workspaces",
                "separator",
                "panes",
                "separator",
                "title"
            ]
        );
        assert_eq!(cfg.separator_text, "│", "the default text");
        assert!(!cfg.modules.contains_key("separator"), "drawn, not run");
        let cfg = with_user(r#"ranma.module("separator", { text = " | " })"#).unwrap();
        assert_eq!(cfg.separator_text, " | ");
        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        for (opt, offender) in [
            ("priority = 10", "priority"),
            ("style = 'x'", "style"),
            ("hover_style = 'x'", "hover_style"),
            ("max_width = 3", "max_width"),
            ("render = function() return 'x' end", "render"),
            ("txt = '|'", "txt"),
        ] {
            let e = err(&format!("ranma.module('separator', {{ {opt} }})"));
            assert!(
                e.contains("takes only text") && e.contains(&format!("`{offender}`")),
                "{e}"
            );
        }
        assert!(err("ranma.module('separator', { text = 3 })").contains("text is a string"));
        assert!(err("ranma.module('separator', { text = '' })").contains("one cell or more"));
        assert!(err("ranma.module('separator', { text = '\\t' })").contains("control"));
    }

    #[test]
    fn bar_and_modules() {
        let cfg = load_from(None, None, None).unwrap();
        assert_eq!(names(&cfg.bar.left), vec!["mode", "session", "workspaces"]);
        assert!(matches!(cfg.modules["clock"].kind, ModuleKind::Lua { .. }));

        let cfg = with_user(
            r#"
            ranma.bar { right = { "load", "clock" } }
            ranma.module("load", { interval = 5, exec = "cat /proc/loadavg", format = "L %s" })
            ranma.module("workspaces", { show = "all" })
            "#,
        )
        .unwrap();
        assert_eq!(names(&cfg.bar.right), vec!["load", "clock"]);
        // Only the side given changes.
        assert_eq!(names(&cfg.bar.left), vec!["mode", "session", "workspaces"]);
        assert_eq!(cfg.workspaces_shown, 10);
        assert!(
            !cfg.workspaces_numbers_only,
            "program names are the default"
        );
        assert_eq!(cfg.workspaces_nested, NestedWorkspaces::Focused);
        let all = with_user("ranma.module('workspaces', { nested = 'all' })").unwrap();
        assert_eq!(all.workspaces_nested, NestedWorkspaces::All);
        assert!(with_user("ranma.module('workspaces', { nested = 'yes' })").is_err());
        let numbers = with_user("ranma.module('workspaces', { label = 'number' })").unwrap();
        assert!(numbers.workspaces_numbers_only);
        let e = with_user("ranma.module('workspaces', { label = 'title' })").unwrap_err();
        assert!(e.to_string().contains("label = \"title\""), "{e}");
        match &cfg.modules["load"].kind {
            ModuleKind::Exec {
                command, format, ..
            } => {
                assert_eq!(command, "cat /proc/loadavg");
                assert_eq!(format.as_deref(), Some("L %s"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn paste_settings_are_read_strictly() {
        let d = with_user("").unwrap();
        assert!(d.settings.paste_upload, "uploading is the default");
        assert_eq!(d.settings.paste_image_command, None);
        let c =
            with_user(r#"ranma.set { paste = { upload = false, image_command = "pngpaste -" } }"#)
                .unwrap();
        assert!(!c.settings.paste_upload);
        assert_eq!(
            c.settings.paste_image_command.as_deref(),
            Some("pngpaste -")
        );
        let err = format!(
            "{:#}",
            with_user("ranma.set { paste = { uplaod = true } }").unwrap_err()
        );
        assert!(err.contains("uplaod"), "{err}");
        assert!(with_user(r#"ranma.set { paste = { image_command = " " } }"#).is_err());
        assert_eq!(
            d.settings.open_here_kinds,
            crate::fetch::DEFAULT_KINDS,
            "init.lua's list is the built-in one"
        );
        let c = with_user(r#"ranma.set { open_here_kinds = { "png", "html" } }"#).unwrap();
        assert_eq!(c.settings.open_here_kinds, ["png", "html"]);
        for bad in ["sh", "desktop", "HTML", ".png", ""] {
            let src = format!(r#"ranma.set {{ open_here_kinds = {{ "{bad}" }} }}"#);
            let e = format!("{:#}", with_user(&src).unwrap_err());
            assert!(e.contains(&format!("`{bad}` is not a kind")), "{bad}: {e}");
        }
    }

    #[test]
    fn the_windows_clipboard_is_on_until_turned_off() {
        assert!(with_user("").unwrap().settings.windows_clipboard);
        let c = with_user("ranma.set { windows_clipboard = false }").unwrap();
        assert!(!c.settings.windows_clipboard);
        assert!(with_user(r#"ranma.set { windows_clipboard = "yes" }"#).is_err());
    }

    #[test]
    fn the_system_clipboard_is_on_until_turned_off() {
        assert!(with_user("").unwrap().settings.system_clipboard);
        let c = with_user("ranma.set { system_clipboard = false }").unwrap();
        assert!(!c.settings.system_clipboard);
        assert!(with_user(r#"ranma.set { system_clipboard = 1 }"#).is_err());
    }

    #[test]
    fn the_which_key_hint_setting() {
        let d = load_from(None, None, None).unwrap();
        assert_eq!(
            d.settings.wm_mode_hint,
            Some(std::time::Duration::from_millis(500))
        );
        let off = with_user("ranma.set { wm_mode = { hint = false } }").unwrap();
        assert_eq!(off.settings.wm_mode_hint, None);
        let slow = with_user("ranma.set { wm_mode = { hint = 1.5 } }").unwrap();
        assert_eq!(
            slow.settings.wm_mode_hint,
            Some(std::time::Duration::from_millis(1500))
        );
        let e = format!(
            "{:#}",
            with_user("ranma.set { wm_mode = { hint = -1 } }").unwrap_err()
        );
        assert!(e.contains("wm_mode.hint"), "{e}");
        assert!(with_user("ranma.set { wm_mode = { hint = 'soon' } }").is_err());
    }

    #[test]
    fn master_layout_and_its_ratio() {
        let cfg = with_user("ranma.set { layout = 'master', master_ratio = 0.6 }").unwrap();
        assert_eq!(cfg.settings.layout, Layout::Master);
        assert_eq!(cfg.settings.master_ratio, 0.6);
        let e = format!(
            "{:#}",
            with_user("ranma.set { master_ratio = 0.95 }").unwrap_err()
        );
        assert!(e.contains("master_ratio"), "{e}");
    }

    #[test]
    fn layouts_are_declared_in_lua_and_checked() {
        use crate::layouts::SplitName;
        let cfg = with_user(
            r#"
            ranma.layout("dev", {
              split = "horizontal",
              { cwd = "~/projects/kumiko", command = "nvim", size = 2 },
              { split = "vertical", { command = "yarn run dev" }, {} },
            })
            "#,
        )
        .unwrap();
        let dev = &cfg.layouts["dev"];
        assert_eq!(dev.split, Some(SplitName::Horizontal));
        assert_eq!(dev.children[0].command.as_deref(), Some("nvim"));
        assert_eq!(dev.children[0].size, Some(2.0));
        assert_eq!(dev.children[1].children.len(), 2);
        assert_eq!(dev.panes().len(), 3);

        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        assert!(
            err(r#"ranma.layout("a", { split = "horizontal", { comand = "x" } })"#)
                .contains("unknown key `comand`")
        );
        assert!(err(r#"ranma.layout("a", { split = "diagonal", {}, {} })"#).contains("diagonal"));
        assert!(err(r#"ranma.layout("a", { {}, {} })"#).contains("needs split"));
        assert!(err(r#"ranma.layout("two words", {})"#).contains("no slashes or spaces"));
    }

    #[test]
    fn session_accents_by_name() {
        let cfg = with_user("ranma.session('kumiko', { accent = '#ff6a6a' })").unwrap();
        assert_eq!(
            cfg.session_accents.get("kumiko"),
            Some(&theme::Color::Rgb(0xff, 0x6a, 0x6a))
        );
        for (src, needle) in [
            ("ranma.session('x', { colour = 'red' })", "colour"),
            ("ranma.session('x', { accent = 'pink' })", "pink"),
        ] {
            let err = format!("{:#}", with_user(src).unwrap_err());
            assert!(err.contains(needle), "{src}: {err}");
        }
    }

    #[test]
    fn system_modules_are_defined_by_naming_them() {
        let cfg = with_user("ranma.bar { right = { 'cpu', 'mem' } }").unwrap();
        assert_eq!(
            cfg.modules["cpu"].interval,
            Some(std::time::Duration::from_secs(2))
        );
        assert!(matches!(
            cfg.modules["mem"].kind,
            ModuleKind::Mem { format: None }
        ));
        // Configured, before or after the bar names it.
        let cfg = with_user(
            "ranma.module('cpu', { interval = 1, format = 'C %s' })\nranma.bar { right = { 'cpu' } }",
        )
        .unwrap();
        assert_eq!(
            cfg.modules["cpu"].interval,
            Some(std::time::Duration::from_secs(1))
        );
        assert!(
            matches!(&cfg.modules["cpu"].kind, ModuleKind::Cpu { format: Some(f) } if f == "C %s")
        );
        // Not named, not defined: nothing ticks for a module nobody sees.
        assert!(
            !load_from(None, None, None)
                .unwrap()
                .modules
                .contains_key("cpu")
        );
    }

    #[test]
    fn bar_mistakes_are_named() {
        for (src, needle) in [
            ("ranma.bar { right = { 'nope' } }", "nope"),
            ("ranma.bar { middle = { 'title' } }", "middle"),
            ("ranma.module('x', { interval = 5 })", "exactly one"),
            ("ranma.module('x', { exec = 'true' })", "needs an interval"),
            (
                "ranma.module('x', { render = function() end, format = '%s' })",
                "declare them",
            ),
            (
                "ranma.module('x', { render = function() end, every = 5 })",
                "every",
            ),
            (
                "ranma.module('x', { render = function() end, interval = 0 })",
                "positive",
            ),
            ("ranma.module('title', { show = 'all' })", "built in"),
            ("ranma.module('workspaces', { show = 'some' })", "some"),
            (
                "ranma.module('cpu', { exec = 'true' })",
                "only interval, format",
            ),
            ("ranma.module('mem', { interval = -1 })", "positive"),
        ] {
            let err = format!("{:#}", with_user(src).unwrap_err());
            assert!(err.contains(needle), "{src}: {err}");
        }
    }

    #[test]
    fn runtime_api_refuses_at_config_load() {
        for src in [
            "ranma.action('quit')",
            "ranma.notify('x')",
            "ranma.state()",
            "ranma.toast('x')",
        ] {
            let err = format!("{:#}", with_user(src).unwrap_err());
            assert!(err.contains("not at config load"), "{src}: {err}");
        }
        // A bad action is caught where it is written, even inside a function body
        // that only runs later: at call time, with the line.
        let err = format!("{:#}", with_user("ranma.action('fly')").unwrap_err());
        assert!(err.contains("fly"), "{err}");
    }

    #[test]
    fn toast_options_are_checked() {
        for (src, needle) in [
            ("ranma.toast('x', { loud = true })", "loud"),
            ("ranma.toast('x', { timeout = -1 })", "timeout"),
            ("ranma.toast('x', { urgent = 'yes' })", "urgent"),
            ("ranma.toast('x', { on_click = 'focus' })", "on_click"),
        ] {
            let err = format!("{:#}", with_user(src).unwrap_err());
            assert!(err.contains(needle), "{src}: {err}");
        }
    }

    #[test]
    fn update_settings() {
        let cfg = load_from(None, None, None).unwrap();
        assert_eq!(cfg.settings.updates, UpdateMode::Remind);
        assert_eq!(cfg.settings.update_check_hours, 24.0);
        assert_eq!(builtin(&cfg, "shift+u"), Some(Action::Update));
        let cfg = with_user("ranma.set { updates = 'prompt', update_check_hours = 6 }").unwrap();
        assert_eq!(cfg.settings.updates, UpdateMode::Prompt);
        assert_eq!(cfg.settings.update_check_hours, 6.0);
        for (src, needle) in [
            ("ranma.set { updates = 'always' }", "always"),
            ("ranma.set { update_check_hours = 0 }", "positive"),
        ] {
            let err = format!("{:#}", with_user(src).unwrap_err());
            assert!(err.contains(needle), "{src}: {err}");
        }
    }

    #[test]
    fn nested_settings() {
        let cfg = load_from(None, None, None).unwrap();
        assert_eq!(cfg.settings.nested, NestedMode::Auto);
        assert_eq!(cfg.settings.outer_leader, "ctrl+alt+b".parse().unwrap());
        assert_eq!(cfg.settings.title_host, TitleHost::Ssh);
        assert!(cfg.settings.splash, "the splash is on by default");
        assert!(
            !with_user("ranma.set { splash = false }")
                .unwrap()
                .settings
                .splash
        );
        assert!(with_user("ranma.set { splash = 'yes' }").is_err());
        let cfg = with_user("ranma.set { title_host = 'always' }").unwrap();
        assert_eq!(cfg.settings.title_host, TitleHost::Always);
        assert!(with_user("ranma.set { title_host = 'sometimes' }").is_err());
        assert_eq!(cfg.settings.theme_colors, ThemeColors::Own);
        let cfg = with_user("ranma.set { theme_colors = 'outer' }").unwrap();
        assert_eq!(cfg.settings.theme_colors, ThemeColors::Outer);
        let cfg = with_user("ranma.set { theme_colors = 'inner' }").unwrap();
        assert_eq!(cfg.settings.theme_colors, ThemeColors::Inner);
        assert!(with_user("ranma.set { theme_colors = 'inherit' }").is_err());
        assert_eq!(with_user("").unwrap().settings.restore, RestoreMode::Ask);
        let cfg = with_user("ranma.set { restore = 'off' }").unwrap();
        assert_eq!(cfg.settings.restore, RestoreMode::Off);
        assert!(with_user("ranma.set { restore = 'always' }").is_err());
        let cfg = with_user("ranma.set { nested = 'off', outer_leader = 'ctrl+alt+a' }").unwrap();
        assert_eq!(cfg.settings.nested, NestedMode::Off);
        let err = format!(
            "{:#}",
            with_user("ranma.set { outer_leader = 'ctrl+b' }").unwrap_err()
        );
        assert!(err.contains("differ"), "{err}");
    }

    #[test]
    fn globs() {
        assert!(glob("htop", "htop"));
        assert!(!glob("htop", "htop -d 5"));
        assert!(glob("htop*", "htop -d 5"));
        assert!(glob("*NVIM*", "keys.rs - NVIM"));
        assert!(glob("?vim", "nvim"));
        assert!(glob("*", ""));
        assert!(!glob("a*b", "acd"));
        assert!(glob("a*b*c", "a-b-b-c"));
    }

    #[test]
    fn rules() {
        let cfg = with_user(
            r#"
            ranma.rule { command = "htop*", float = true, size = { 70, 60 } }
            ranma.rule { title = "*NVIM*", workspace = 2, silent = true }
            ranma.rule { command = "btop", size = { 50, 50 } }
            "#,
        )
        .unwrap();
        assert_eq!(cfg.rules.len(), 3);
        assert!(cfg.rules[0].matches_command("htop -d 5"));
        assert!(!cfg.rules[0].matches_title("htop"));
        assert_eq!(cfg.rules[1].workspace, Some(2));
        // A size implies floating.
        assert!(cfg.rules[2].float);
        for (src, needle) in [
            ("ranma.rule { float = true }", "command, title, program"),
            ("ranma.rule { command = 'x' }", "does nothing"),
            ("ranma.rule { command = 'x', size = { 5, 50 } }", "10-100"),
            ("ranma.rule { command = 'x', workspace = 0 }", "from 1"),
            (
                "ranma.rule { command = 'x', float = true, silent = true }",
                "silent",
            ),
            ("ranma.rule { command = 'x', floating = true }", "floating"),
        ] {
            let err = format!("{:#}", with_user(src).unwrap_err());
            assert!(err.contains(needle), "{src}: {err}");
        }
    }

    #[test]
    fn rules_on_what_runs_in_a_pane() {
        let cfg = with_user(
            r#"
            ranma.rule { program = "ssh", host = "prod*", name = "PROD", badge = { "!", "prod", "urgent" } }
            ranma.rule { cwd = "~/projects/*", title = "*nvim*", badge = { "✎" } }
            "#,
        )
        .unwrap();
        let (prod, edit) = (&cfg.rules[0], &cfg.rules[1]);
        assert!(prod.is_late() && edit.is_late());
        assert_eq!(prod.name.as_deref(), Some("PROD"));
        let b = prod.badge.as_ref().unwrap();
        assert_eq!(
            (b.glyph.as_str(), b.word.as_str(), b.role),
            ("!", "prod", crate::screen::Role::Urgent)
        );
        // Every matcher it gives must match; one not read yet does not.
        assert!(prod.matches_late("x", Some("ssh"), None, Some("prod-db")));
        assert!(!prod.matches_late("x", Some("ssh"), None, Some("staging")));
        assert!(!prod.matches_late("x", Some("ssh"), None, None));
        assert!(edit.matches_late("nvim main.rs", None, Some("~/projects/ranma"), None));
        assert!(!edit.matches_late("zsh", None, Some("~/projects/ranma"), None));
        // A late rule never fires on its title alone, as a title rule would.
        assert!(!edit.matches_title("nvim main.rs"));
        for (src, needle) in [
            (
                "ranma.rule { command = 'x', program = 'y', float = true }",
                "one or the other",
            ),
            ("ranma.rule { program = 'x', badge = { } }", "glyph"),
            (
                "ranma.rule { program = 'x', badge = { 'abc' } }",
                "1-2 characters",
            ),
            (
                "ranma.rule { program = 'x', badge = { '!', 'w', 'loud' } }",
                "loud",
            ),
            ("ranma.rule { program = 'x' }", "does nothing"),
            ("ranma.rule { program = 'x', nmae = 'y' }", "nmae"),
        ] {
            let err = format!("{:#}", with_user(src).unwrap_err());
            assert!(err.contains(needle), "{src}: {err}");
        }
    }

    /// renames.rs's test-only entries, through every parser that asks it.
    #[test]
    fn old_names_are_read_as_their_new_ones_with_a_warning() {
        let dir = config_tree(
            "renames",
            &[
                (
                    "init.lua",
                    r#"
                    ranma.set { lead = "ctrl+a", theme = "t" }
                    ranma.bind("x", "old_close_pane", { description = "close" })
                    ranma.on("old_bell", function() end)
                    ranma.module("m", { exec = "true", period = 5 })
                    "#,
                ),
                (
                    "themes/t.toml",
                    "[colors]\nold_border_active = \"#ff0000\"\n",
                ),
            ],
        );
        let cfg = load_dir(Some(&dir), None).unwrap();
        assert_eq!(cfg.settings.leader, "ctrl+a".parse().unwrap());
        let x = &cfg.binds[&"x".parse().unwrap()];
        assert!(matches!(&x.action, BindAction::Builtin(a) if *a == Action::ClosePane));
        assert_eq!(x.desc.as_deref(), Some("close"));
        assert!(cfg.hooks.contains_key(&Event::Bell));
        assert_eq!(
            cfg.modules["m"].interval,
            Some(std::time::Duration::from_secs(5))
        );
        assert_eq!(
            cfg.theme.colors.border_active,
            crate::theme::Color::Rgb(0xff, 0, 0)
        );
        let w = cfg.warnings.join("\n");
        for needle in [
            "setting `lead` is now `leader`",
            "action `old_close_pane` is now `close_pane`",
            "event `old_bell` is now `bell`",
            "bind option `description` is now `desc`",
            "module option `period` is now `interval`",
            "theme key `colors.old_border_active` is now `colors.border_active`",
            // Where it is: the line in init.lua, and the theme's file.
            "init.lua:2: ranma.set",
            "t.toml",
        ] {
            assert!(w.contains(needle), "no `{needle}` in:\n{w}");
        }
        let _ = std::fs::remove_dir_all(&dir);

        let dir = config_tree(
            "renames-file",
            &[("settings.toml", "[set]\nlead = 'ctrl+q'\n")],
        );
        let cfg = load_dir(Some(&dir), None).unwrap();
        assert_eq!(cfg.settings.leader, "ctrl+q".parse().unwrap());
        assert!(
            cfg.warnings
                .iter()
                .any(|w| w.contains("settings.toml: the setting `lead`")),
            "{:?}",
            cfg.warnings
        );
        let _ = std::fs::remove_dir_all(&dir);

        let e = format!(
            "{:#}",
            with_user(r#"ranma.bind("x", "old_gone")"#).unwrap_err()
        );
        assert!(e.contains("removed in 0.0.2"), "{e}");
    }

    #[test]
    fn lua_syntax_errors_surface() {
        assert!(with_user("ranma.bind(").is_err());
    }

    /// A config directory with these files, fresh for each test.
    /// The tests' `load`: the production one would find this machine's hako.
    fn load(config_dir: Option<&Path>) -> Result<Config> {
        load_dir(config_dir, None)
    }

    fn config_tree(tag: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = crate::scratch::dir(&format!("plugins-{tag}"));
        for (path, src) in files {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, src).unwrap();
        }
        dir
    }

    fn bound(cfg: &Config, keys: &str) -> Option<String> {
        Some(cfg.binds.get(&keys.parse().unwrap())?.label.clone())
    }

    #[test]
    fn plugins_load_before_init_lua_and_require_finds_lua_dir() {
        let dir = config_tree(
            "order",
            &[
                ("lua/util.lua", "return { action = 'equalize' }"),
                ("lua/deep/init.lua", "return { action = 'help' }"),
                (
                    "plugin/a.lua",
                    "ranma.bind('f5', require('util').action)\n\
                     ranma.bind('f6', require('deep').action)\n\
                     ranma.bind('f7', 'help')",
                ),
                ("init.lua", "ranma.bind('f7', 'equalize')"),
            ],
        );
        let cfg = load(Some(&dir)).unwrap();
        assert_eq!(bound(&cfg, "f5").as_deref(), Some("equalize"));
        assert_eq!(bound(&cfg, "f6").as_deref(), Some("help"), "?/init.lua");
        assert_eq!(
            bound(&cfg, "f7").as_deref(),
            Some("equalize"),
            "init.lua runs after plugins and has the last word"
        );
        assert_eq!(cfg.plugins.len(), 1);
        assert!(cfg.plugins[0].error.is_none());
    }

    /// The configurations in doc/examples are copied whole by readers, so one
    /// the strict parser rejects would fail on the first thing they try.
    /// A server begins in a profile with what its setup made; one the
    /// configuration no longer declares leaves it on the base, saying so.
    #[test]
    fn a_server_begins_in_a_profile_or_says_why_not() {
        let dir = std::env::temp_dir().join(format!("ranma-in-profile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("init.lua"),
            r#"ranma.profile("main", { setup = function()
                 ranma.set { mouse_wheel_lines = 7 }
               end })"#,
        )
        .unwrap();
        let base = || load_dir(Some(&dir), None).unwrap();
        let wheel = base().settings.mouse_wheel_lines;
        assert_ne!(wheel, 7, "the setup runs only in a load made for it");

        let cfg = base().in_profile_from(Some(&dir), None, "main");
        assert_eq!(cfg.profile.as_deref(), Some("main"));
        assert_eq!(cfg.settings.mouse_wheel_lines, 7);
        assert!(cfg.warnings.is_empty(), "{:?}", cfg.warnings);

        let cfg = base().in_profile_from(Some(&dir), None, "gone");
        assert_eq!(cfg.profile, None);
        assert_eq!(cfg.settings.mouse_wheel_lines, wheel);
        assert!(
            cfg.warnings
                .iter()
                .any(|w| w.contains("profile gone did not load")),
            "{:?}",
            cfg.warnings
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `ranma.set { profile = ... }` names a declared profile to start in,
    /// checked once every file has declared its own (card c470).
    #[test]
    fn the_start_profile_must_be_declared() {
        let cfg = with_user(
            r#"ranma.profile("main", { set = { layout = "master" } })
               ranma.set { profile = "main" }"#,
        )
        .unwrap();
        assert_eq!(cfg.settings.start_profile.as_deref(), Some("main"));
        assert_eq!(cfg.profile, None, "the load itself is the base's");
        let e = format!(
            "{:#}",
            with_user(r#"ranma.set { profile = "mian" }"#).unwrap_err()
        );
        assert!(
            e.contains("profile = \"mian\" is no declared profile"),
            "{e}"
        );
        // Declared after the call is fine: checked at the end.
        assert!(
            with_user(
                r#"ranma.set { profile = "late" }
                   ranma.profile("late", { set = { layout = "master" } })"#
            )
            .is_ok()
        );
    }

    #[test]
    fn logs_open_in_the_pager_unless_set_to_the_editor() {
        let cfg = with_user("").unwrap();
        assert_eq!(cfg.settings.logs_open, LogsOpen::Pager);
        let cfg = with_user(r#"ranma.set { logs_open = "editor" }"#).unwrap();
        assert_eq!(cfg.settings.logs_open, LogsOpen::Editor);
        let e = format!(
            "{:#}",
            with_user(r#"ranma.set { logs_open = "nvim" }"#).unwrap_err()
        );
        assert!(e.contains("nvim"), "{e}");
    }

    #[test]
    fn a_theme_key_given_to_ranma_bar_says_where_it_belongs() {
        let err = |src: &str| format!("{:#}", with_user(src).unwrap_err());
        for src in [
            r#"ranma.bar { left = { "mode" }, join = "arrows" }"#,
            r#"ranma.profile("p", { bar = { join = "arrows" } })"#,
        ] {
            let e = err(src);
            assert!(e.contains("`join` is the theme's"), "{src}: {e}");
            assert!(e.contains("under [bar] in the theme"), "{e}");
        }
        // A name that is nobody's keeps the plain message.
        let e = err(r#"ranma.bar { joni = "arrows" }"#);
        assert!(e.contains("unknown field `joni`"), "{e}");
        assert!(crate::theme::is_bar_key("separator") && crate::theme::is_bar_key("join"));
        assert!(!crate::theme::is_bar_key("joni") && !crate::theme::is_bar_key("center_min"));
    }

    #[test]
    fn a_module_takes_a_priority_and_widths_and_a_bar_group_a_priority() {
        let cfg = with_user(
            r#"
            ranma.module("title", { priority = 30, max_width = "40%" })
            ranma.module("cpu", { min_width = 8 })
            ranma.module("cpu", { priority = 5 })
            ranma.bar { right = { { "cpu", "mem", priority = 20 } } }
            "#,
        )
        .unwrap();
        let fit = |n: &str| cfg.module_fits[n];
        assert_eq!(fit("title").priority, Some(30));
        assert_eq!(fit("title").max_width, Some(BarWidth::Percent(40)));
        assert_eq!(BarWidth::Percent(40).cells(80), 32);
        assert_eq!(
            fit("cpu"),
            ModuleFit {
                priority: Some(5),
                min_width: Some(BarWidth::Cells(8)),
                max_width: None
            },
            "a later call keeps what it does not name"
        );
        assert_eq!(
            cfg.bar.right,
            vec![TitleEntry::Group {
                pieces: vec!["cpu".into(), "mem".into()],
                style: None,
                priority: Some(20)
            }]
        );
        for (src, want) in [
            (
                r#"ranma.module("cpu", { priority = 101 })"#,
                "priority is a number 0-100",
            ),
            (
                r#"ranma.module("cpu", { max_width = "0%" })"#,
                "max_width is a number of cells",
            ),
            (
                r#"ranma.module("cpu", { max_width = "40" })"#,
                "max_width is a number of cells",
            ),
            (
                r#"ranma.module("cpu", { min_width = 0 })"#,
                "min_width is a number of cells",
            ),
            (
                r#"ranma.module("cpu", { min_width = 9, max_width = 4 })"#,
                "min_width is wider than max_width",
            ),
            (
                r#"ranma.titlebar { right = { { "title", priority = 3 } } }"#,
                "not `priority`",
            ),
        ] {
            let e = format!("{:#}", with_user(src).unwrap_err());
            assert!(e.contains(want), "{src}: {e}");
        }
    }

    #[test]
    fn examples_load() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("doc/examples");
        let mut seen = 0;
        for entry in std::fs::read_dir(&root).unwrap() {
            let dir = entry.unwrap().path();
            if !dir.is_dir() {
                continue;
            }
            let cfg = load(Some(&dir)).unwrap_or_else(|e| panic!("{}: {e:#}", dir.display()));
            assert!(
                cfg.warnings.is_empty(),
                "{}: {:?}",
                dir.display(),
                cfg.warnings
            );
            seen += 1;
        }
        assert!(seen > 0, "no examples under {}", root.display());

        let shot = load(Some(&root.join("screenshot"))).unwrap();
        assert_eq!(shot.theme.name, "sumi");
        assert_eq!(shot.theme.bar.position, crate::theme::BarPosition::Top);
        assert_eq!(names(&shot.bar.center), ["pane_strip"]);
        assert!(
            !shot.theme.bar.chip_left.is_empty(),
            "the round current workspace"
        );

        let show = load(Some(&root.join("showcase"))).unwrap();
        assert_eq!(show.theme.name, "kiln");
        assert!(show.titlebar.is_some(), "the title bar's pieces");
        assert_eq!(show.hint_patterns.len(), 3);
        assert_eq!(show.theme.border.edges, [crate::theme::Edge::Top]);
        assert_eq!(names(&show.bar.center), ["workspaces"]);
        assert_eq!(
            show.module_fits["title"].max_width,
            Some(BarWidth::Percent(30))
        );
    }

    #[test]
    fn a_failing_plugin_is_dropped_whole_and_the_rest_load() {
        let dir = config_tree(
            "drop",
            &[
                (
                    "plugin/a_bad.lua",
                    "ranma.bind('f5', 'help')\nerror('boom')",
                ),
                ("plugin/b_good.lua", "ranma.bind('f6', 'help')"),
                ("plugin/c_typo.lua", "ranma.set { no_such_setting = 1 }"),
            ],
        );
        let cfg = load(Some(&dir)).unwrap();
        assert_eq!(bound(&cfg, "f5"), None, "its bind went with it");
        assert_eq!(bound(&cfg, "f6").as_deref(), Some("help"));
        let errors: Vec<_> = cfg.plugins.iter().map(|p| p.error.is_some()).collect();
        assert_eq!(errors, [true, false, true], "sourced in name order");
        assert!(cfg.plugins[0].error.as_ref().unwrap().contains("boom"));
        assert!(
            cfg.plugins[2]
                .error
                .as_ref()
                .unwrap()
                .contains("no_such_setting"),
            "a plugin is parsed as strictly as init.lua"
        );
    }

    #[test]
    fn a_folder_a_failed_plugin_emptied_stays_empty() {
        let dir = config_tree(
            "emptied",
            &[
                (
                    "plugin/agents.lua",
                    "ranma.bind('i a', 'help')\nerror('boom')",
                ),
                ("init.lua", "ranma.bind('i', { folder = 'agents' })"),
            ],
        );
        let cfg = load(Some(&dir)).expect("the plugin's error is reported, not the folder");
        let i: Chord = "i".parse().unwrap();
        assert!(cfg.binds[&i].folder().unwrap().binds.is_empty());
        assert!(cfg.plugins[0].error.is_some());
    }

    /// A stand-in for hako: `setup` records what it was given.
    fn fake_hako(tag: &str) -> PathBuf {
        config_tree(
            &format!("hako-{tag}"),
            &[(
                "lua/hako/init.lua",
                "local M = {}\n\
                 function M.setup(specs, opts) _G.HAKO_SETUP = { specs = specs, opts = opts }; HAKO_CALLS = (HAKO_CALLS or 0) + 1 end\n\
                 return M",
            )],
        )
    }

    fn hako_calls(cfg: &Config) -> i64 {
        cfg.lua
            .globals()
            .get::<Option<i64>>("HAKO_CALLS")
            .unwrap()
            .unwrap_or(0)
    }

    fn first_spec(cfg: &Config) -> Option<String> {
        let t: Table = cfg.lua.globals().get("HAKO_SETUP").ok()?;
        let specs: Table = t.get("specs").ok()?;
        specs.get::<Option<String>>(1).ok()?
    }

    #[test]
    fn hako_is_set_up_with_the_default_specs_when_init_lua_says_nothing() {
        let hako = fake_hako("default");
        let cfg = load_full(None, None, None, Some(&hako), None).unwrap();
        assert_eq!(cfg.hako, crate::hako::State::Loaded(hako.clone()));
        assert_eq!(hako_calls(&cfg), 1);
        assert_eq!(first_spec(&cfg).as_deref(), Some(crate::hako::REPO));
        assert!(
            cfg.packages
                .iter()
                .any(|p| p.canonicalize().unwrap() == hako.canonicalize().unwrap()),
            "hako is a package, watched like the rest"
        );
        assert!(cfg.plugins.iter().all(|p| p.error.is_none()));
        assert_eq!(cfg.settings.plugin_manager, PluginManager::Hako);
    }

    #[test]
    fn an_init_lua_that_sets_hako_up_itself_is_left_alone() {
        let hako = fake_hako("own");
        let cfg = load_full(
            None,
            None,
            Some(r#"require("hako").setup({ "me/thing.ranma" }, { lockfile = "/tmp/x.json" })"#),
            Some(&hako),
            None,
        )
        .unwrap();
        assert_eq!(hako_calls(&cfg), 1, "set up once, by init.lua");
        assert_eq!(first_spec(&cfg).as_deref(), Some("me/thing.ranma"));
        assert_eq!(cfg.hako, crate::hako::State::Loaded(hako));
    }

    #[test]
    fn plugin_manager_none_leaves_hako_out_even_when_it_is_cloned() {
        let hako = fake_hako("none");
        let cfg = load_full(
            None,
            None,
            Some(r#"ranma.set { plugin_manager = "none" }"#),
            Some(&hako),
            None,
        )
        .unwrap();
        assert_eq!(cfg.hako, crate::hako::State::Off);
        assert_eq!(hako_calls(&cfg), 0);
        assert!(cfg.packages.is_empty(), "never packadded");
        // And a require of it then says why it is not there.
        let err = load_full(
            None,
            None,
            Some(r#"ranma.set { plugin_manager = "none" } require("hako")"#),
            Some(&hako),
            None,
        )
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap_or_default();
        assert!(err.contains("plugin_manager = \"none\""), "{err}");
        // Unknown names are refused, as every setting's are.
        let bad = load_from(None, None, Some(r#"ranma.set { plugin_manager = "lazy" }"#));
        assert!(bad.is_err());
    }

    #[test]
    fn a_missing_hako_is_reported_for_the_app_to_clone() {
        let nowhere = std::env::temp_dir().join("ranma-hako-missing-never-made");
        let cfg = load_full(None, None, None, Some(&nowhere), None).unwrap();
        assert_eq!(cfg.hako, crate::hako::State::Missing(nowhere));
        assert!(cfg.packages.is_empty());
        // Tests and `load_from` leave the manager out entirely.
        let cfg = load_from(None, None, None).unwrap();
        assert_eq!(cfg.hako, crate::hako::State::Off);
    }

    #[test]
    fn hakos_setup_failing_is_a_dropped_plugin_not_a_failed_config() {
        let hako = config_tree(
            "hako-broken",
            &[(
                "lua/hako/init.lua",
                "return { setup = function() error('no network') end }",
            )],
        );
        let cfg = load_full(None, None, None, Some(&hako), None).unwrap();
        let load = cfg
            .plugins
            .iter()
            .find(|p| p.path == hako)
            .expect("listed as a plugin");
        assert!(load.error.as_deref().unwrap_or("").contains("no network"));
        assert_eq!(cfg.hako, crate::hako::State::Loaded(hako));
    }

    #[test]
    fn packages_carry_their_own_lua_and_plugin_dirs() {
        let dir = config_tree(
            "pack",
            &[
                ("pack/ext/start/hist/lua/hist.lua", "return 'help'"),
                (
                    "pack/ext/start/hist/plugin/hist.lua",
                    "ranma.bind('f5', (require('hist')))\nranma.bind('f6', 'help')",
                ),
                (
                    "pack/ext/opt/lazy/plugin/lazy.lua",
                    "error('opt/ is not sourced')",
                ),
                ("plugin/mine.lua", "ranma.bind('f6', 'equalize')"),
            ],
        );
        let cfg = load(Some(&dir)).unwrap();
        assert_eq!(bound(&cfg, "f5").as_deref(), Some("help"));
        assert_eq!(
            bound(&cfg, "f6").as_deref(),
            Some("equalize"),
            "the user's own plugin/ runs after packages"
        );
        assert_eq!(cfg.plugins.len(), 2);
        assert!(cfg.plugins.iter().all(|p| p.error.is_none()));
    }

    #[test]
    fn the_users_lua_dir_shadows_a_packages() {
        let dir = config_tree(
            "shadow",
            &[
                ("pack/ext/start/p/lua/m.lua", "return 'help'"),
                ("lua/m.lua", "return 'equalize'"),
                ("init.lua", "ranma.bind('f5', (require('m')))"),
            ],
        );
        let cfg = load(Some(&dir)).unwrap();
        assert_eq!(bound(&cfg, "f5").as_deref(), Some("equalize"));
    }

    #[test]
    fn packadd_loads_a_package_from_anywhere_in_init_luas_order() {
        let pkg = config_tree(
            "padd-pkg",
            &[
                ("lua/hist.lua", "return 'help'"),
                ("lua/m.lua", "return 'help'"),
                (
                    "plugin/hist.lua",
                    "ranma.option('hist.n', { type = 'int', default = 3 })\n\
                     ranma.bind('f5', (require('hist')))\nranma.bind('f6', 'help')",
                ),
            ],
        );
        let init = format!(
            "ranma.bind('f5', 'equalize')\n\
             local ok, err = ranma.packadd('{0}')\n\
             assert(ok and err == nil)\n\
             assert(ranma.packadd('{0}/') == true, 'a second packadd is a no-op')\n\
             ranma.bind('f6', 'equalize')\n\
             ranma.bind('f7', (require('m')))",
            pkg.display()
        );
        let dir = config_tree(
            "padd",
            &[("lua/m.lua", "return 'equalize'"), ("init.lua", &init)],
        );
        let cfg = load(Some(&dir)).unwrap();
        assert_eq!(
            bound(&cfg, "f5").as_deref(),
            Some("help"),
            "the package ran where init.lua added it"
        );
        assert_eq!(
            bound(&cfg, "f6").as_deref(),
            Some("equalize"),
            "and init.lua went on after it"
        );
        assert_eq!(
            bound(&cfg, "f7").as_deref(),
            Some("equalize"),
            "the user's lua/ still shadows a package's"
        );
        assert_eq!(
            cfg.plugins.len(),
            1,
            "sourced once, listed for ranma health"
        );
        assert!(cfg.plugins[0].error.is_none());
        assert_eq!(cfg.packages, [pkg.canonicalize().unwrap()]);
    }

    #[test]
    fn a_packadded_plugin_that_fails_is_dropped_and_init_lua_goes_on() {
        let pkg = config_tree(
            "padd-bad-pkg",
            &[
                (
                    "plugin/a_bad.lua",
                    "ranma.bind('f5', 'help')\nerror('boom')",
                ),
                (
                    "plugin/b_hang.lua",
                    "ranma.bind('f6', 'help')\nwhile true do end",
                ),
                ("plugin/c_good.lua", "ranma.bind('f7', 'help')"),
            ],
        );
        let init = format!(
            "local ok, err = ranma.packadd('{}')\n\
             ranma.bind('f8', ok and 'help' or 'equalize')\n\
             assert(err:find('boom'), err)\n\
             local gone, why = ranma.packadd('/no/such/package')\n\
             assert(not gone and why:find('no package'), why)",
            pkg.display()
        );
        let dir = config_tree("padd-bad", &[("init.lua", &init)]);
        let start = Instant::now();
        let cfg = load(Some(&dir)).expect("a broken package never fails init.lua");
        assert!(start.elapsed() < LOAD_BUDGET * 3, "{:?}", start.elapsed());
        assert_eq!(bound(&cfg, "f5"), None, "dropped whole");
        assert_eq!(bound(&cfg, "f6"), None, "stopped at its own budget");
        assert_eq!(bound(&cfg, "f7").as_deref(), Some("help"));
        assert_eq!(bound(&cfg, "f8").as_deref(), Some("equalize"));
        let errors: Vec<_> = cfg.plugins.iter().map(|p| p.error.is_some()).collect();
        assert_eq!(errors, [true, true, false]);
    }

    #[test]
    fn packadd_skips_a_start_package_and_works_only_while_loading() {
        let dir = config_tree(
            "padd-start",
            &[
                (
                    "pack/ext/start/p/plugin/p.lua",
                    "ranma.option('p.n', { type = 'int', default = 1 })",
                ),
                (
                    "init.lua",
                    "assert(ranma.packadd('pack/ext/start/p') == true)",
                ),
            ],
        );
        let cfg = load(Some(&dir)).expect("not sourced twice: its option is declared once");
        assert_eq!(cfg.plugins.len(), 1);
        assert!(
            cfg.packages.is_empty(),
            "already watched with the config dir"
        );
        let e = cfg
            .lua
            .load("ranma.packadd('/tmp')")
            .exec()
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("only works while the configuration loads"),
            "{e}"
        );
    }

    #[test]
    fn a_plugin_that_never_returns_is_stopped() {
        let dir = config_tree(
            "hang",
            &[
                (
                    "plugin/a_loop.lua",
                    "ranma.bind('f5', 'help')\nwhile true do end",
                ),
                ("plugin/b_ok.lua", "ranma.bind('f6', 'help')"),
            ],
        );
        let start = Instant::now();
        let cfg = load(Some(&dir)).unwrap();
        assert!(start.elapsed() < LOAD_BUDGET * 3, "{:?}", start.elapsed());
        assert!(cfg.plugins[0].error.as_ref().unwrap().contains("stopped"));
        assert_eq!(bound(&cfg, "f5"), None);
        assert_eq!(bound(&cfg, "f6").as_deref(), Some("help"));
    }

    #[test]
    fn a_callback_is_stopped_at_its_budget_even_under_pcall() {
        let cfg = load_from(None, None, None).unwrap();
        let run = |src: &str| {
            let start = Instant::now();
            let r = cfg.watchdog.run(CALL_BUDGET, || cfg.lua.load(src).exec());
            (r, start.elapsed())
        };
        let (r, took) = run("while true do end");
        assert!(r.unwrap_err().to_string().contains("stopped"));
        assert!(took < CALL_BUDGET * 3, "{took:?}");
        // pcall catches the hook's error, but the loop around it runs on and
        // trips the hook again outside any pcall.
        let (r, _) = run("while true do pcall(function() while true do end end) end");
        assert!(r.is_err());
        let (r, _) = run(
            "local co = coroutine.create(function() while true do end end)\n\
             assert(coroutine.resume(co))",
        );
        assert!(r.is_err(), "a coroutine inherits the hook");
        // Disarmed after a run: quick code afterwards is untouched.
        assert!(cfg.lua.load("for i = 1, 1e6 do end").exec().is_ok());
    }

    #[test]
    fn timers_made_at_load_start_with_the_config_and_go_with_a_failing_plugin() {
        let dir = config_tree(
            "timers",
            &[
                (
                    "plugin/a_bad.lua",
                    "ranma.every(100, function() end)\nerror('x')",
                ),
                ("plugin/b_ok.lua", "ranma.defer(10, function() end)"),
            ],
        );
        let cfg = load(Some(&dir)).unwrap();
        assert_eq!(
            cfg.jobs.timer_count(),
            1,
            "the failed plugin's timer went with it"
        );
        let err = |src: &str| with_user(src).unwrap_err().to_string();
        assert!(err("ranma.every(10, function() end)").contains("too often"));
        assert!(err("ranma.defer(-1, function() end)").contains("0 or more"));
        assert!(err("ranma.spawn('true')").contains("not at config load"));
    }

    #[test]
    fn spawn_options_are_strict() {
        let cfg = load_from(None, None, None).unwrap();
        cfg.lua.set_app_data(Runtime::default());
        let err = |src: &str| cfg.lua.load(src).exec().unwrap_err().to_string();
        assert!(err("ranma.spawn('x', { on_exti = print })").contains("unknown option `on_exti`"));
        assert!(err("ranma.spawn('x', { timeout = 'soon' })").contains("`timeout` must be"));
        assert!(err("ranma.spawn({})").contains("empty command"));
        assert!(err("ranma.spawn(3)").contains("string or a list"));
        cfg.lua
            .load("ranma.spawn({ 'ls', '-l' }, { cwd = '/' })")
            .exec()
            .unwrap();
        let rt = cfg.lua.remove_app_data::<Runtime>().unwrap();
        assert!(matches!(&rt.ops[..], [Op::Spawn(_, s)] if s.argv == ["ls", "-l"] && !s.lines));
    }

    #[test]
    fn building_the_config_from_a_bind_is_an_error_not_a_crash() {
        let cfg = load_from(None, None, None).unwrap();
        cfg.lua.set_app_data(Runtime::default());
        for call in [
            "ranma.set { splash = false }",
            "ranma.bind('f5', 'help')",
            "ranma.unbind('t')",
            "ranma.unbind_all()",
            "ranma.on('pane_open', function() end)",
            "ranma.bar { left = {} }",
            "ranma.module('m', { render = function() return '' end })",
            "ranma.rule { title = 'x', workspace = 2 }",
            "ranma.session('s', { accent = '#ff0000' })",
            "ranma.profile('p', {})",
            "ranma.toolbar('t', { buttons = { { 'x', 'help' } } })",
            "ranma.layout('l', { split = 'horizontal', {}, {} })",
        ] {
            let e = cfg.lua.load(call).exec().unwrap_err().to_string();
            assert!(
                e.contains("only works while the configuration loads"),
                "{call}: {e}"
            );
        }
    }

    #[test]
    fn plugins_have_events_of_their_own() {
        let cfg = with_user(
            r#"
            got = {}
            ranma.on("user:build", function(d) table.insert(got, "a" .. d.n) end)
            ranma.on("user:build", function(d) table.insert(got, "b" .. d.n) end)
            ranma.on("user:loop", function() ranma.emit("loop") end)
            "#,
        )
        .unwrap();
        cfg.lua.set_app_data(Runtime::default());
        cfg.lua
            .load("ranma.emit('build', { n = 1 }) ranma.emit('nobody', 2)")
            .exec()
            .unwrap();
        let got: Vec<String> = cfg.lua.load("return got").eval().unwrap();
        assert_eq!(got, ["a1", "b1"], "in order, there and then");
        let e = cfg
            .lua
            .load("ranma.emit('loop')")
            .exec()
            .unwrap_err()
            .to_string();
        assert!(e.contains("nested 8 deep"), "{e}");
        cfg.lua.remove_app_data::<Runtime>();
        assert!(
            cfg.lua
                .load("ranma.emit('build', {})")
                .exec()
                .unwrap_err()
                .to_string()
                .contains("not at config load")
        );

        let err = |src: &str| with_user(src).unwrap_err().to_string();
        assert!(err("ranma.on('user:', print)").contains("needs a name"));
        assert!(err("ranma.on('buld', print)").contains("user:<name>"));
    }

    #[test]
    fn the_new_events_parse_and_pane_idle_is_a_range() {
        for e in [
            "command_started",
            "cwd_change",
            "title_change",
            "bell",
            "pane_idle",
            "hover",
        ] {
            assert!(e.parse::<Event>().is_ok(), "{e}");
        }
        let cfg = with_user("ranma.set { pane_idle = 2.5 }").unwrap();
        assert_eq!(
            cfg.settings.pane_idle,
            std::time::Duration::from_millis(2500)
        );
        assert_eq!(
            load_from(None, None, None)
                .unwrap()
                .settings
                .pane_idle
                .as_secs(),
            5
        );
        assert!(
            with_user("ranma.set { pane_idle = 0 }")
                .unwrap_err()
                .to_string()
                .contains("0.5 to 3600")
        );
    }

    /// Every key the defaults leave in a table, as dotted leaves.
    fn leaf_keys(prefix: &str, t: &toml::Table, out: &mut Vec<String>) {
        for (k, v) in t {
            let key = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            match v {
                toml::Value::Table(sub) => leaf_keys(&key, sub, out),
                _ => out.push(key),
            }
        }
    }

    #[test]
    fn the_registry_covers_every_setting_and_theme_key_or_says_why_not() {
        let cfg = load_from(None, None, None).unwrap();
        let v = cfg.values.borrow();
        let has = |k: &str| v.options.iter().any(|o| o.key == k);
        let mut keys = Vec::new();
        leaf_keys("", &v.layers.default_set, &mut keys);
        for k in &keys {
            assert!(
                has(k) || crate::options::SET_NOT_IN_PANEL.contains(&k.as_str()),
                "ranma.set's `{k}` is neither in the options registry nor in SET_NOT_IN_PANEL"
            );
        }
        let mut keys = Vec::new();
        leaf_keys("", &v.layers.default_theme, &mut keys);
        for k in &keys {
            let left_out = crate::options::NOT_IN_PANEL
                .iter()
                .any(|n| k == n || k.starts_with(&format!("{n}.")));
            assert!(
                has(k) || left_out,
                "the theme's `{k}` is neither an option nor in NOT_IN_PANEL"
            );
        }
        // And every option names something real.
        for o in v.options.iter() {
            let found = match o.home {
                crate::options::Home::Init => {
                    crate::options::get(&v.layers.default_set, &o.key).is_some()
                }
                crate::options::Home::Theme => {
                    crate::options::get(&v.layers.default_theme, &o.key).is_some()
                }
            };
            assert!(
                found || o.unset.is_some(),
                "option `{}` is in no default layer",
                o.key
            );
        }
    }

    #[test]
    fn plugins_declare_options_set_them_and_read_them() {
        let dir = config_tree(
            "options",
            &[
                (
                    "plugin/history.lua",
                    "ranma.option('history.max_results', { type = 'int', min = 1, max = 500, default = 100 })\n\
                     ranma.option('history.case', { type = 'bool', default = false })\n\
                     seen = ranma.get('history.max_results')",
                ),
                (
                    "init.lua",
                    "ranma.set { history = { max_results = 20 }, splash = false }",
                ),
            ],
        );
        let cfg = load(Some(&dir)).unwrap();
        assert!(!cfg.settings.splash);
        cfg.lua.set_app_data(Runtime::default());
        let get = |k: &str| {
            cfg.lua
                .load(format!("return ranma.get('{k}')"))
                .eval::<Value>()
                .unwrap()
        };
        assert_eq!(get("history.max_results").as_integer(), Some(20));
        assert_eq!(get("history.case").as_boolean(), Some(false));
        assert_eq!(get("splash").as_boolean(), Some(false));
        assert_eq!(
            get("border.style").as_string().unwrap().to_str().unwrap(),
            "rounded"
        );
        let seen: i64 = cfg.lua.load("return seen").eval().unwrap();
        assert_eq!(seen, 100, "at load, a plugin reads its default");
        let v = cfg.values.borrow();
        let o = v
            .options
            .iter()
            .find(|o| o.key == "history.max_results")
            .unwrap();
        assert!(o.plugin && o.group == "history");
        assert_eq!(
            v.layers.value(o, crate::options::Layer::File),
            Some(toml::Value::Integer(20))
        );

        let err = |src: &str| with_user(src).unwrap_err().to_string();
        assert!(
            err("ranma.option('wm_mode.x', { type = 'bool', default = true })")
                .contains("ranma's own")
        );
        assert!(err("ranma.option('p.x', { type = 'bool', default = true }) ranma.option('p.x', { type = 'bool', default = true })").contains("declared twice"));
        assert!(
            err(
                "ranma.option('p.x', { type = 'bool', default = true }) ranma.set { p = { y = 1 } }"
            )
            .contains("no option `p.y`")
        );
        assert!(
            err("ranma.option('p.x', { type = 'int', default = 1 }) ranma.set { p = { x = 'a' } }")
                .contains("whole number")
        );
        assert!(err("ranma.set { nope = 1 }").contains("unknown field `nope`"));
        assert!(err("ranma.get('nope.x')").contains("no option"));
        assert!(err("ranma.get('border.style')").contains("not loaded yet"));
    }

    #[test]
    fn settings_toml_wins_over_init_lua_and_the_theme() {
        let dir = config_tree(
            "panelfile",
            &[
                ("init.lua", "ranma.set { splash = false, mouse = 'hover' }"),
                (
                    "settings.toml",
                    "[set]\nmouse = 'off'\n[set.wm_mode]\nhint = false\n\n[set.gone]\nx = 1\n\n[theme.panes]\ndim_unfocused = 0.4\n",
                ),
            ],
        );
        let cfg = load(Some(&dir)).unwrap();
        assert_eq!(cfg.settings.mouse, MouseMode::Off);
        assert!(!cfg.settings.splash, "init.lua still says the rest");
        assert_eq!(cfg.settings.wm_mode_hint, None);
        assert_eq!(cfg.theme.panes.dim_unfocused, 0.4);
        assert!(cfg.warnings[0].contains("`gone`"), "{:?}", cfg.warnings);
        let v = cfg.values.borrow();
        let o = |k: &str| v.options.iter().find(|o| o.key == k).unwrap().clone();
        use crate::options::Layer;
        let mouse = o("mouse");
        assert_eq!(
            v.layers.value(&mouse, Layer::Default),
            Some(toml::Value::String("click".into()))
        );
        assert_eq!(
            v.layers.value(&mouse, Layer::File),
            Some(toml::Value::String("hover".into()))
        );
        assert_eq!(
            v.layers.value(&mouse, Layer::Panel),
            Some(toml::Value::String("off".into()))
        );
        let dim = o("panes.dim_unfocused");
        assert_eq!(
            v.layers.value(&dim, Layer::File),
            None,
            "the theme says 0, as the default does"
        );
        assert_eq!(v.layers.effective(&dim), Some(toml::Value::Float(0.4)));

        // Written back, it reads the same.
        let path = dir.join("settings.toml");
        let f = read_settings_file(&path).unwrap();
        write_settings_file(&path, &f).unwrap();
        assert_eq!(read_settings_file(&path).unwrap(), f);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("# Written by ranma's settings panel")
        );

        let bad = |text: &str| {
            let d = config_tree("panelbad", &[("settings.toml", text)]);
            load(Some(&d)).unwrap_err().to_string()
        };
        assert!(bad("[sett]\nx = 1\n").contains("unknown table `sett`"));
        assert!(bad("[set]\nmouse = 'sideways'\n").contains("settings.toml"));
        assert!(
            format!(
                "{:#}",
                load(Some(&config_tree(
                    "panelbad2",
                    &[("settings.toml", "[theme.panes]\ndim_unfocused = 'x'\n")]
                )))
                .unwrap_err()
            )
            .contains("settings.toml")
        );
    }

    #[test]
    fn plugins_read_and_write_json() {
        let cfg = load_from(None, None, None).unwrap();
        let v: i64 = cfg
            .lua
            .load(r#"local t = ranma.json.decode('[{"pane": "5", "n": 3, "busy": true}]') return t[1].n"#)
            .eval()
            .unwrap();
        assert_eq!(v, 3);
        let s: String = cfg
            .lua
            .load(r#"return ranma.json.encode({ a = 1 })"#)
            .eval()
            .unwrap();
        assert_eq!(s, r#"{"a":1}"#);
        let e = cfg
            .lua
            .load("ranma.json.decode('{oops')")
            .exec()
            .unwrap_err()
            .to_string();
        assert!(e.contains("ranma.json.decode"), "{e}");
        // null is nil, so `if x then` reads it as nothing.
        let nil: bool = cfg
            .lua
            .load(r#"local t = ranma.json.decode('{"a": null, "b": [1, null, 3]}') return t.a == nil and not t.a and t.b[3] == 3 and t.b[2] == nil"#)
            .eval()
            .unwrap();
        assert!(nil, "JSON null decodes to nil");
    }
}
