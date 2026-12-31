# Roadmap

Each milestone ends in something usable, and none starts before the previous one
works. The design behind all of them is `DESIGN.md`.

## 0. Configuration — done

- [x] `init.lua` loaded over built-in defaults; `ranma.set`, `bind`, `unbind`,
  `unbind_all`, `on`
- [x] Strict parsing of keys, actions, settings, events and bind options, with
  file and line in the error
- [x] TOML themes with inheritance and strict keys
- [x] `--dump-config`, `--dump-theme`, `--check-config`

## 1. Panes that are real terminals

The exit test: `nvim` in one pane and `htop` in another, both correct, through
resizes of the host terminal, with zero redraws while idle. Passed 2026-09-28
(see `TESTING.md`): 0 CPU ticks idle, ~8 MB RSS with two shells.

- [x] PTY per pane with its own I/O thread (alacritty_terminal's event loop)
- [x] `alacritty_terminal` per pane; render its grid through `ratatui`
- [x] Container tree, dwindle placement, directional focus by geometry
- [x] Leader + sticky WM mode; keys re-encoded for the pane's modes outside it
- [x] Resize: host resize → layout → each PTY
- [x] Draw on change only; coalesce floods at the frame cap (120 fps)
- [x] Borders and gaps from the theme; WM-mode indicator; pane titles on borders
- [x] Outer gaps per side (`outer_top`, `outer_bottom`, `outer_left`, `outer_right`)
- [x] Decide `shift+digit` handling: use `alt+digit` (DESIGN.md, "Digits: Alt, not Shift")

Pulled forward from milestone 2 because the tree made them cheap: `resize`,
`move` (swap), `toggle_split`, `fullscreen`.

## 2. A window manager — done

- [x] Workspaces 1-99 (1-10 on keys), move to workspace (following and silent), urgent on bell
- [x] Floating layer, mouse move/resize in WM mode, `toggle_floating`
- [x] Groups (tabbed) and `group_next`/`group_prev`, clickable tabs
- [x] Scratchpad
- [x] The bar: built-in and Lua/exec modules, clickable workspaces, theme styles
- [x] Lua bind actions and event hooks fire, with defined event payloads;
  `ranma.action`, `ranma.notify`, `ranma.state`
- [x] Hot reload that keeps the last good config on error

Also in this milestone, asked for along the way: global binds (`alt+arrows` focus
without the leader), `Enter` leaves WM mode, `resize` with Hyprland's
grow/shrink semantics (since 2026-10-14 the arrow moves the border instead,
DESIGN.md "Resize keys point where the border goes"), and the mouse outside WM mode — click (or hover) to focus,
clicks and wheel passed to programs that use the mouse, the wheel through
scrollback otherwise. That last part was milestone 3's.

## 3. Daily driver — done

- [x] Sessions and the session switcher (create by typing a name, rename); pane
  switcher across sessions
- [x] Copy mode on alacritty's vi mode; search (`leader /`) over the whole
  history; OSC 52 clipboard for copies and passed through for programs
- [x] Mouse passthrough and bracketed paste (done early, in M1 and M2)
- [x] Window rules in Lua (command and title globs: float, size, workspace)
- [x] Floating panes remember where they floated
- [x] Help (`leader ?`): every bind, filterable, runnable
- [x] Move a workspace, whole, to another session (`leader m`); switchers open
  on and mark where you are
- [x] Command palette (`leader :`): help and every action in one picker, the
  mode by prefix (`?`, `:`/`>`), typed command lines parsed before they run
- [x] The palette offers an action's argument as it is typed: profiles,
  toolbars, sessions, workspaces, layouts, modes, modules, servers and the
  words the action names (c546)
- [x] `:!make` in the palette: a shell command in a float that stays (c585)
- [x] Unnamed workspaces named after the program in their focused pane
  (` 3:nvim `); the title names the host you are on over SSH (`⧉ ranma@vps`),
  one host however deep the nesting

## 4. A server — done

Closing the terminal must not end what runs in it (DESIGN.md, "A daemon, and a
client that holds nothing").

- [x] The window manager runs as a server; the terminal runs a client that holds
  no state (frames over a Unix socket: events up, bytes down)
- [x] One server per terminal: attach to the most recent detached one, else a new
  one; `ranma ls`, `attach NAME`, `kill NAME`, `--standalone`
- [x] Detach by closing the terminal, by losing SSH, or with `leader d`; quitting
  hangs up every shell and waits for them
- [x] Servers outlive their terminal (setsid), log to `~/.cache/ranma/`, refuse
  attaching to themselves
- [x] Server switcher (`leader S`) and `attach NAME` from inside: the client is
  passed to another server without leaving the terminal; `Ctrl+X` kills one
- [x] Several terminals on one server: `attach NAME` shares, `--steal` takes;
  the screen follows the terminal last typed in; a stalled client is dropped

## 5. What tuios had that fits

Mapped from tuios on 2026-09-29: what it does that ranma's design has room for,
leaving out what DESIGN.md's non-goals refuse (remote hosts, agent tooling, web
and SSH servers, animation).

- [x] `equalize` (`leader =`); tuios's rotate is `toggle_split`, which already existed
- [x] Floats sized by percentage and snapped to corners and halves
- [x] Built-in `cpu` and `mem` bar modules
- [x] A per-session accent colour
- [x] Socket commands for scripts: `ranma panes`, `send`, `capture`, `wait`
- [x] `ranma popup`: a command in a float, its output returned
- [x] A tmux shim: a stated subset of tmux, for programs that drive it
- [x] Synchronized input to marked panes
- [x] A master-stack placement policy
- [x] Dim unfocused panes
- [x] URL hints
- [x] A right-click pane menu
- [x] A right-click workspace menu on the bar
- [x] A `command_finished` hook from OSC 133; OSC 9 and 777 as toasts
- [x] A which-key hint after a pause in WM mode (designed from `doc/briefs/done/WHICH_KEY.md`)

## 6. One bar for nested ranmas

A ranma inside ranma (over SSH, say) draws its own bar, and both show the
title and the clock. Instead: the inner ranma reports its workspaces outward,
the outermost bar shows them nested, and the inner draws no bar when it knows
an outer shows it.

- [x] Design: `doc/briefs/done/NESTED_BAR.md`, handoff in `doc/handoffs/done/`
- [x] The report: a private OSC with a protocol version, sent on change, read
  off the PTY by the outer's scanner; an unknown or missing version looks as
  today
- [x] The outer answers the client's startup query, so the inner knows an
  outer is there (per attach); focus says when it is shown
- [x] The outer bar nests the focused pane's ranma; a setting expands all
- [x] A nested pane's border: no title, and none at all when it fills the
  workspace
- [x] A collapsed holder counts the inner's workspaces in use (` 3:vps[2] `),
  and a connection is named for where it goes (` 2:vps `, not ` 2:ssh `)
- [x] An unfocused nested ranma is a label on its pane's border, not a second
  bar (design: `doc/briefs/done/UNFOCUSED_BAR.md`, handoff in
  `doc/handoffs/done/`); protocol 2, with 1 still understood
- [x] A ranma reached from the scratchpad (an `ssh` started there) is held by
  `S` as a workspace holds one: expanded while shown, counted while hidden
- [x] `theme_colors = "outer"`: an inner ranma draws with the outer's
  `[colors]`, sent with the answer at attach and laid over its own leniently
- [x] `theme_colors = "inner"`: the outer draws with the focused inner's
  `[colors]`, carried in its report (the innermost's, relayed one level at a
  time) and dropped when focus leaves it
- [x] `pane_strip` shows the panes of the innermost ranma on the path with
  two or more, from the report's `panes`
- [x] Bar modules follow the nested path: the report's `modules`, drawn in
  place of the outer's modules of the same name (`nested = "follow"`,
  `"own"`, `"hide"`); the clocks stay the desk's
- [x] A click on a followed module acts in the ranma it came from:
  `module_click`, sent as one bracketed paste carrying the inner's token
  (the report's `clicks` and `click_token`), so nothing is typed over a
  modal

## 7. Upgrading without closing anything

A server takes a new build by re-executing itself, keeping every PTY and its
client (DESIGN.md, "Upgrading a server in place").

- [x] A PTY type that adopts a running child (fd, pid, pidfd)
- [x] Panes to and from text: history, screen, cursor, modes, palette
- [x] The handover: state out, readers held, descriptors kept, exec
- [x] Restoring: adopt panes, the listener and the clients; SIGWINCH the programs
- [x] Restored at the size the terminal has now, not the one it attached with
- [x] Safety: `--check-handover` before exec, the old binary kept to fall back to
- [x] `ranma upgrade [NAME|--all]`; `install.sh` upgrades every server
- [x] Updates from a managed clone (`$XDG_DATA_HOME/ranma/repo`), not the
  path the binary was built at; `RANMA_SOURCE_DIR` for one run

## 8. A mobile view, from scriptable pieces

A phone or tablet in Termux attaches over SSH and gets a touch-sized screen,
built in Lua (mobile.ranma) from pieces that work on the desktop too (DESIGN.md, "A
mobile view").

- [x] Design: `doc/briefs/done/MOBILE_VIEW.md`, handoff in `doc/handoffs/done/`
- [x] The click that takes a shared screen does nothing else
- [x] Client facts: `RANMA_MOBILE` / `attach --mobile`, `ranma.client()`,
  `driver_change`
- [x] Profiles: overrides used over the base, switched from Lua or an action
- [x] `monocle`, `focus next|prev`, the `pane_strip` module
- [x] Toolbars, button states, `send`, `latch`, seven theme roles
- [x] A large bar, and chrome that folds away as the screen gets shorter
- [x] Sheets, `pane_menu`, `workspace_switcher`
- [x] The touch toolbar and `mobile` profile in the defaults, unused until
  switched to
- [x] A `leader` action, and the touch toolbar's leader in place of Ctrl
  (Termux's extra-keys row has Ctrl already)
- [x] A `keyboard` action, and the touch toolbar's keyboard button in place of
  Esc (Termux's extra-keys row has Esc too)
- [x] The touch toolbar, the `mobile` profile and the hook that follows the
  driver as a plugin the default setup installs (mobile.ranma; hako's
  `install = true`), so a phone switches without pasted Lua

## 9. Files into a pane that runs ssh

DESIGN.md, "Pasting files into a pane that runs ssh".

- [x] Design agreed
- [x] `paste_image`, the clipboard command per platform, `paste.image_command`
- [x] Upload with the pane's own ssh argv, held input, cancel and timeout
- [x] A pasted image path into an ssh pane uploads (WSL paths too), `paste.upload`
- [x] Any file, not only images: copied files read off the clipboard
  (`text/uri-list`, Windows' file drop list), several at once, a dragged
  file's path uploaded, names kept
- [x] `paste.image_command` may name files (a `files` line, then paths) and
  has its own 5 minutes: Android's file picker on the phone (c524)

## 10. Layouts and looks from tmux

DESIGN.md, "Layouts: tmux's presets, and saved ones" and "Looks: what tmux
lets you style".

- [x] Design agreed
- [x] `select_layout` and `next_layout`: tmux's five presets
- [x] Saved layouts: `ranma.layout`, `save_layout`, `load_layout` and its picker
- [x] `ranma dump-layout`: a workspace or a layout as the Lua that declares it
- [x] Hover selects: the pointer over a menu or picker row makes it the selection
- [x] `[styles]`: text attributes per role
- [x] Border titles (`title`, `title_align`, `title_format`), `indicator`,
  `ascii` and `custom` line sets, `floating_style`
- [x] `panes.active_bg` / `inactive_bg`, selection colours
- [x] `[palette]`: the colours programs in panes draw with, under their own
- [x] `[roles.<name>]`: styles of a theme's own for bar modules
- [x] Gradient borders, one colour per cell (`colors.border_*_gradient`)
- [x] Window rules on `program`, `cwd` and `host`; `name`, `badge` and `group` effects
- [x] A pane's own looks: a rule's `style`, `pane:style`
- [x] Placements in Lua: `ranma.placement`, `ranma.h` / `ranma.v`, messages from the keys, `ranma layout-preview`
- [x] Mouse binds: `ranma.mouse`, on a pane's text, its border or the background
- [x] Hooks: `layout_change`, `pane_resize`, `float_change`, `workspace_rename`, `before_close`
- [x] `choose_theme`: a picker that shows each theme as it is selected
- [x] The picker, redrawn (designed from `doc/briefs/done/PICKER.md`, held to
  `doc/handoffs/PICKER_MOCK.txt` cell for cell)
- [x] Workspace formats, module grounds and caps

- [x] A server's snapshot, written after activity and on exit, offered by a
  fresh server (`Enter` typed, `r` run), and the `restore` action
- [x] The snapshot surviving a real shutdown: written on `SIGTERM`/`SIGHUP`,
  before the panes close, and kept when the shells hang up first; the
  offer's keys shown; the first shell restored into its place
- [x] The splash: an empty workspace shows the logo and the keys to start
  (`splash`)

## 11. Plugins: Neovim's shape

DESIGN.md, "Plugins: Neovim's shape, in Lua". The core grows primitives; the
features below the line live outside the repository.

- [x] Design agreed
- [x] Loading: `lua/` on `require`, `plugin/*.lua`, `pack/*/start/*`, all
  watched; a failing plugin dropped whole; the 200 ms watchdog
- [x] `ranma.packadd(dir)`: a package from anywhere, for a plugin manager
- [x] Design: `doc/briefs/done/PLUGIN_MANAGER.md`, handoff in `doc/handoffs/PLUGIN_MANAGER.md`
- [x] What the manager's screen needed, for every plugin: meter values, `s:ask` (with a typed line), paired keys, `s:push`/`s:pop`, a row's options `group`, `on_click` on modules; a reload closes plugin screens
- [x] The options registry, with ranma's own settings declared through it;
  `ranma.option`, `ranma.get`, `settings.toml` read and applied
- [x] `option_change`, fired by the settings panel
- [x] `ranma --dump-types`, `ranma lua`, `ranma health`
- [x] Pane reading and acting: `ranma.pane(id)`, `ranma.panes()`
- [x] `pane:link_at(line, col)`
- [x] `pane:cursor()` (the line under the cursor, the offset in characters,
  what was typed at a prompt), `pane:alt_screen()` and `screen_change`, a
  mode's `cursor` shape
- [x] `pane:marks()` (OSC 133 prompt positions): each command's prompt,
  command line, output and finish, from tags the PTY scanner puts on the grid
- [x] Events: `command_started`, `cwd_change`, `title_change`, `bell`,
  `pane_idle`, `hover`, `user:<name>`
- [x] Time and processes: `defer`, `every`, `cancel`, `spawn`, `kill`
- [x] State: `pane.vars`, `ranma.store` (`workspace.vars` left out; DESIGN.md says why)
- [x] Keys: user modes (`ranma.mode`), user commands (`ranma.command`)
- [x] Keys: which-key folders and groups (designed from `doc/briefs/done/WHICH_KEY_GROUPS.md`)
- [x] Every action has a default key: settings, the tmux extras, and the `x` (pane) and `y` (layouts) folders
- [x] Man pages, generated: ranma(1) and a page per command, ranma(5) from CONFIG.md, ranma-keys(7) from the defaults
- [x] Drawing: `picker` and `input`
- [x] `ranma.profiles()` (each with where it was declared) and `profile_change`, for a profile picker (profiles.ranma)
- [x] Profiles that set anything: `theme = { base = ... }`, and `setup`, a layer run after `init.lua` in a load made for the profile
- [x] Design: `doc/briefs/PLUGIN_PANEL.md`, handoff in `doc/handoffs/`
- [x] Plugin screens: `ranma.screen` (designed from the handoff)
- [x] Tooltips: `ranma.tooltip`, `pane:link_at`
- [x] Badges: `pane:badge` on borders
- [x] `pane:watch`, measured first (the screen, not completed lines: DESIGN.md)
- [x] `ranma.open`: `ranma open` from Lua, floats straight into the floating layer
- [x] Design: `doc/briefs/done/SETTINGS_PANEL.md`, handoff in `doc/handoffs/`
- [x] The settings panel and `settings.toml` (designed from `doc/handoffs/done/SETTINGS_PANEL.html`)
- [x] The slot hands the keyboard to the panes and stays open (click, focus move, `leader p`); `q` closes a screen
- [x] `export_settings`: what the panel saved, moved into a module and a theme of ranma's own (`files`) or merged into `init.lua` and the theme in use (`merge`), checked by loading without `settings.toml`

Plugins, not here: a repository each (`masshirodev/history.ranma`,
`compose.ranma`, `openpath.ranma`, `linkhover.ranma`, `agents.ranma`),
installed by a plugin manager that is itself a plugin (hako,
`masshirodev/hako.ranma`), on `ranma.packadd`. hako comes with ranma: the
core clones it on the first start (`plugin_manager`, 2026-10-10), so a fresh
install has a plugin manager without anyone's dotfiles.

## 12. More from tmux

DESIGN.md, "More from tmux, in order". Built in this order, one card each.

- [x] Pane numbers: `display_panes`
- [x] The last workspace and the last pane: `workspace last`, `focus last`
- [x] Activity and silence marks on workspaces: `monitor_activity`, `monitor_silence`
- [x] Panes that stay when their program ends (`remain_on_exit`, `respawn_pane`)
- [x] Paste buffers and a picker over them: `choose_buffer`, `paste_buffer`
- [x] Pane scrollbars: `panes.scrollbar`
- [x] Logging a pane's output (`pipe_pane`)
- [x] ASCII-art backgrounds behind the panes: the theme's `[background]`
- [x] Several backgrounds: one per workspace, by number or at random (`background.pick`, `[background.workspaces]`, `background_shuffle`)
- [x] Reopening a pane closed by hand, and a list of them with what they showed (`reopen_pane`, `closed_panes`)
- [x] Whole workspaces moved and merged: `swap_workspace`, `merge_workspace`
- [x] Closing a workspace by number without going there: `close_workspace`, `Ctrl+X` in the workspace switcher
- [x] Images in panes: the kitty graphics protocol by Unicode placeholders

## 13. Niri's strip

- [x] `layout = "scrolling"`: a strip of columns and a view that follows
  focus, peeks and edges, four new keys, `pane_strip` columns, saved widths
  (designed from `doc/briefs/done/SCROLLING_LAYOUT.md`)
- [x] A layout per workspace, so one workspace can be a strip and the rest
  dwindle (`workspace_layout`, the handoff's "worth doing next to it")

## 14. Releases that break nothing by surprise

ranma is released and packaged, so an upgrade now arrives through a package
manager onto a running server and a config written for the last version. Strict
parsing makes a renamed name an error, and `ranma upgrade` makes the handover a
contract between two builds.

- [x] Design: what a release promises not to break (semver before and after
  1.0, renames, the handover's version, plugin capability checks)
- [x] CI: the previous release against this build (its config, a handover
  both ways, its client and server)
- [x] Renamed names: an old config name read as its new one, with a warning
- [x] `ranma.has(name)`: plugins ask for a capability, not a version
- [x] `CHANGELOG.md`, with breaking changes first in the release notes

Bar widgets in Lua, once listed here as "later, maybe", came in pieces:
Lua and exec modules, `refresh_module` and `module_shown`.

## 15. macOS

The decision is DESIGN.md's "Linux and macOS, not native Windows". The exit
test: the smoke script and the whole test suite on a macOS runner, and the
daily-driver set (nested ranma over SSH, an upgrade in place, the bar's cpu and
mem) by hand on a Mac. The first half passes (2026-10-13: the suite and the
smoke on macos-15 and macos-15-intel in ci.yml); the second waits for a Mac.

- [x] A Homebrew tap serving the release binaries (Linux and macOS), bumped by release.yml
- [x] `src/os/`: everything that reads `/proc` or opens a pidfd behind one
  module, Linux unchanged
- [x] The macOS half: foreground program, command line and directory from
  libproc, cpu and mem from the host, child exit from kqueue
- [x] Paths: sockets under the 104-byte `sun_path` limit, the config in
  `~/.config/ranma` rather than `~/Library/Application Support`
- [x] Defaults: `open` for links, an image paste command
- [x] CI and release: macOS builds (arm64 and x86_64), the smoke test there,
  macOS tarballs in the release and the tap

## 16. Android, in Termux

A phone or tablet mostly reaches ranma over SSH (milestone 8), but one that is
offline, or away from the workstation, runs it itself. Android is Linux with
its own `target_os`, so it takes `src/os/`'s Linux half; DESIGN.md's "Linux and
macOS, not native Windows" records what differs.

- [x] `src/os/` compiles its Linux half for `target_os = "android"`
- [x] Child exit without `pidfd_open` (kernels before 5.3, which Android
  tablets still ship): a thread in `waitid(WNOWAIT)` closes a pipe
- [x] Built and run on a 4.14 tablet in Termux
- [x] The desk's ranma inside the phone's: one toolbar (mobile.ranma's
  `mobile_nested`), whose buttons follow the focus into the inner ranma
  (`toolbar_target`, c369)
- [x] Release binaries for Termux (`aarch64-linux-android`): cross-built with
  the NDK (`packaging/android.sh`), installed by `install.sh` into `$PREFIX`
- [x] Download and upload by touch: a latch goes with the next tap (so
  ctrl+tap reaches openpath's list), and a download on Android is announced
  with `termux-media-scan` instead of opening a folder (c532)

## 17. Looks you build, not looks you pick

The 2026-11-04 survey: a theme should be able to build a look (a GUI title
bar, say), not only recolour ranma's. DESIGN.md, "Title bars a theme can
build" and "Powerline bars: grounds, groups and arrows", settled from the
design handoff (`doc/handoffs/done/TITLE_BARS_MOCK.txt`). Cards c435 to c446 on
the board; c426 to c434 are the behaviour half of the same survey and are
not listed here.

- [x] Design: `doc/briefs/done/TITLE_BARS.md` and its addendum, one handoff;
  the proposal settled from it (F1-F12, R1-R4, D1-D4, B1-B10)
- [x] A colour may name another colour role (F9)
- [x] `border.edges`, `floating_edges`, `[border.chars]` per edge
- [x] A filled title row: `title_bg_*`, `title_fg_*`, `title_corner_left` / `right`,
  `panes.floating_bg`
- [x] `ranma.titlebar` and `ranma.title_piece`: pieces, buttons, `hover_style`,
  priorities and the handoff's ladder; `tabs`, `index` built in; profiles carry it
- [x] Pane handles: `index`, `zoomed`, `synced`, `urgent`
- [x] `title_ground = "pieces"`: pills on the row, from roles
- [x] The `title` mouse target
- [x] State colours: `state_*` and `state_*_fg`, one precedence, `state_urgent`
  never `mode_bg` (c437)
- [x] Group tab bars: formats, separators, caps (c436)
- [x] `[icons]` and `{icon}` (c438)
- [x] Pane padding, the scrollbar in it (c439)
- [x] Shadows under floats (c440)
- [x] Pickers and toasts follow `border.style`, or `overlay_style` (c441)
- [x] Scrollbar looks (c442)
- [x] Splash art from a file (c443)
- [x] Caps per role, for modules and title pieces (c444)
- [x] Powerline bars: grounds, `style` on built-ins, groups, arrows, sides,
  cuts that keep caps, `center_min` (c445)
- [x] Workspaces in any form, hover colours, `show = N`, `message` placed by the
  config (c446)
- [x] A narrow bar drops modules by `priority`; `min_width` / `max_width`
  (cells or a share of the bar) (c447)

## 18. Behaviour you set

The behaviour half of the 2026-11-04 survey (cards c426 to c434): what was
fixed in the code and is a setting or a bind now.

- [x] Copy mode's keys are binds, its commands actions (c426)
- [x] `word_separators` (c427)
- [x] Hints: an alphabet and patterns of your own (c428)
- [x] `mouse_wheel_lines` (c429)
- [x] Toasts: their corner and default timeout (c430)
- [x] `toasts.pause_on_hover`: the pointer on a toast keeps it (c509)
- [x] A transfer's toast stays while it runs, with a progress bar
- [x] A nested ranma's toasts in the outer's stack (nested protocol 5)
- [x] `buffers_kept` (c431)
- [x] One double-click window, and a setting for it (c432)
- [x] Picker size from the theme (c433)
- [x] An exec module's own timeout (c434)

## 19. Over ssh, and a record of what went wrong

From using milestones 17 and 18 at work, over ssh into the workstation
(2026-11-05): the bar of a ranma inside, and errors that had nowhere to go.

- [x] The expanded nested bar takes arrows and drops by priority (c458)
- [x] `nested_bar = "inner"`: the host's own bar, its modules and look,
  keeping this ranma's workspaces (c464)
- [x] `nested_format = "theme"`: the bracketed workspaces in the theme's
  formats (c465)
- [x] A log of errors and events, `ranma logs`, the `logs` action and
  `logs_open` (c460)
- [x] An error clicked in the bar opens the log, an inner ranma's included
  (c460, c461)
- [x] A `separator` bar module: a rule only where it is listed, never
  dangling, never doubled with `bar.separator` (c499)

- [x] The bar on the left or right, as a sidebar (c525)
- [x] The same as a rail of icons, and a rail that opens under the pointer
  (c525)
- [x] On a side bar: the workspaces of a ranma inside this one, and pills and
  arrows (c525)
- [x] A server shown inside itself through another machine is noticed and the
  loop cut (c559)

Fixed on the way, in the CHANGELOG: a nested ranma vanishing from the outer
bar (c448, c453), pill text in its role's colour (c449), `ranma.bar` naming
a theme key's place (c459), caps with no ground drawn blank (c465).
