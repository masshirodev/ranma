-- ranma default configuration.
--
-- This file is built into the binary and always runs first. Your own
-- ~/.config/ranma/init.lua runs after it, so you only write what you change:
-- re-bind a key to override it, ranma.unbind() it to drop it, or
-- ranma.unbind_all() to start from nothing.
--
-- Plugins sit between the two: ~/.config/ranma/plugin/*.lua and
-- pack/*/start/*/plugin/*.lua run after this file and before yours, and
-- lua/ is on require's path. See "Plugins" in doc/CONFIG.md.
--
-- Print this file with `ranma --dump-config`. Check yours with `ranma --check-config`.

ranma.set {
  -- Press the leader to enter WM mode; every bind below is a key pressed in WM mode.
  -- Pressing the leader again inside WM mode sends it through to the program,
  -- unless you bind the leader chord to something else.
  leader = "ctrl+b",

  -- A theme name, looked up as ~/.config/ranma/themes/<name>.toml, then the built-ins.
  theme = "default",

  -- The plugin manager. "hako" comes with ranma: the first start clones it
  -- into ~/.local/share/ranma/hako/ and reloads, and from then on it installs
  -- and updates the plugins you declare, one spec file each in
  -- ~/.config/ranma/lua/plugins/ (return { "owner/repo" }), or in a
  -- require("hako").setup { ... } call in your init.lua, which then replaces
  -- the default list (hako itself and lua/plugins/). "none" skips all of it:
  -- plugins come from pack/*/start/, ranma.packadd, or a manager of your own.
  plugin_manager = "hako",

  -- How new panes are placed: "dwindle" splits the focused pane along its longer
  -- side, like Hyprland; "manual" splits the way the last toggle_split said, like i3;
  -- "master" keeps one master pane on the left and stacks the rest on the right
  -- (a new pane joins the stack after the focused one; swap_master, leader
  -- shift+m, trades the focused pane with the master); "monocle" shows one
  -- tiled pane at a time with the others as tabs above it (focus left/right,
  -- next/prev, or click a tab), keeping the tree for another layout to use;
  -- "scrolling" is niri's: a workspace is a strip of columns wider than the
  -- screen, a new pane a new column right of the focused one, and the view
  -- scrolls to the focused column (see the scroll_ settings below).
  layout = "dwindle",
  -- The master's share of the width in layout "master", 0.1-0.9. Resizing it
  -- (shift+arrows, or the mouse) sticks.
  master_ratio = 0.55,
  -- Layout "scrolling": the widths e (column_width next) steps through, 1 to
  -- 6, each a fraction of the screen ("1/3") or whole cells; a new column's
  -- width; the narrowest a column gets, border included, 20-500 cells; and
  -- when the view centres the focused column: "never" (move the least),
  -- "always", or "overflow" (when it and the column focus came from do not
  -- fit together).
  scroll_widths = { "1/3", "1/2", "2/3" },
  scroll_width = "1/2",
  scroll_min = 40,
  scroll_center = "never",
  -- Keep a split's direction when its container is resized (Hyprland's dwindle option).
  preserve_split = true,
  -- An empty workspace shows the ranma logo and how to start: Enter opens a
  -- shell, and the key that lists every bind. false leaves it blank.
  splash = true,
  -- Seconds a pane that was printing must stay quiet before the pane_idle
  -- hook hears it (an agent or a build that stopped). 0.5-3600.
  pane_idle = 5,
  -- tmux's remain-on-exit: whether a pane stays when its program ends, with
  -- how it ended written at the bottom. "off" closes it; "failed" keeps it
  -- when the status is not 0 (a build that broke keeps its errors on
  -- screen); "on" always. In a pane that stayed, Enter runs the same command
  -- again where it started, q closes it; respawn_pane does it from anywhere.
  remain_on_exit = "off",
  -- tmux's monitor-activity: a workspace whose panes print while it is not
  -- shown is marked in the bar (colors.ws_activity, else bar_accent) until
  -- you go there.
  monitor_activity = false,
  -- tmux's monitor-silence: the monitor_silence action watches the focused
  -- pane, and when it has printed and then stays quiet this many seconds, a
  -- toast says so and its workspace is marked urgent (a build that finished,
  -- a log that stopped). 1-86400.
  monitor_silence = 10,

  -- nil means $SHELL, then /bin/sh.
  shell = nil,
  scrollback_lines = 10000,
  -- What ends a word for copy mode's w, b and e and for a double click: a path
  -- or a URL with : or = in it is cut there. Take a character out to keep it
  -- in words. alacritty's own set.
  word_separators = ",│`|:\"' ()[]{}<>\t",
  -- Hints (leader o): the letters labels are made of, easiest first, and
  -- whether URLs in the text are labelled (links a program marks always are).
  -- ranma.hint_pattern(regex, { action }) adds targets of your own.
  hint_alphabet = "asdfghjklqwertyuiopzxcvbnm",
  hint_urls = true,

  wm_mode = {
    -- true: WM mode stays on until Esc or Enter (or an action that ends it, like
    -- new_pane). false: every bind is one-shot and returns to the program.
    sticky = true,
    -- Pause this many seconds in WM mode and a panel on the bar lists what the
    -- keys do (the which-key hint); after a key it waits twice as long before
    -- showing again. It never takes a key. false turns it off.
    hint = 0.5,
    -- Where that panel stands: "bar" (on the bar, by the mode), "top_left",
    -- "top_right", "bottom_left", "bottom_right" or "center" of the panes'
    -- space. A ranma.mode may set its own hint_at.
    hint_at = "bar",
  },

  -- What the mouse does outside WM mode:
  --   "click": clicking a pane focuses it; clicks and the wheel reach programs
  --            that use the mouse (nvim, htop), and the wheel scrolls back
  --            through output everywhere else.
  --   "hover": focus follows the pointer, otherwise the same.
  --   "off":   the mouse belongs to your terminal (its own selection); ranma only
  --            uses it in WM mode.
  -- With "click" or "hover", hold Shift while dragging to select text with your
  -- terminal instead (kitty, foot, alacritty, wezterm and xterm all do this).
  mouse = "click",
  -- Lines one notch of the wheel scrolls: through scrollback, in copy mode, and
  -- as arrow keys in a full-screen program that takes no mouse (less, man).
  mouse_wheel_lines = 3,
  -- What the logs action (and a click on an error in the bar) opens ranma's
  -- log in, ~/.local/state/ranma/ranma.log: "pager" (less, at its end) or
  -- "editor" ($VISUAL, else $EDITOR, else vi, on its last line). The log holds
  -- errors in full, tracebacks too, and what the servers did; `ranma logs`
  -- prints its end.
  logs_open = "pager",
  -- While the focus is in a ranma inside this one (ranma over ssh): "outer"
  -- draws this bar, its modules showing that ranma's values where it has a
  -- module of the same name; "inner" draws that ranma's own bar, its modules,
  -- groups, priorities and look, so each host says what its bar shows. This
  -- one's workspaces (with that ranma's in brackets), mode chip, bar position
  -- and its nested = "own" modules' values are kept either way.
  nested_bar = "outer",
  -- The profile in use when ranma starts (a new server, or --standalone): a
  -- reload and an upgrade keep the one in use. Unset, none. It must be declared
  -- (ranma.profile, or a plugin's); ranma.use_profile is for binds and hooks.
  -- profile = "main",
  -- Milliseconds a second press on the same cell has to count as a double
  -- click: double@ mouse binds, a word's selection, a touch double tap.
  mouse_double_click = 400,
  -- A bar on the left or right as a rail (the theme's bar.side_form): how long
  -- the pointer rests on one that opens before it does, how long after the
  -- pointer left it closes, and the rest before a module's tooltip. In
  -- milliseconds, 0 to 5000.
  bar_open_delay = 300,
  bar_close_delay = 400,
  bar_tooltip_delay = 150,
  -- Copies kept to paste again (choose_buffer, leader V; paste_buffer, leader
  -- ]), newest first, in memory only: a clipboard holds passwords.
  buffers_kept = 50,

  -- When ranma's source (its own clone, ~/.local/share/ranma/repo) has new commits:
  --   "remind": a toast and a marker in the bar; leader U installs.
  --   "prompt": ask y/n, as oh-my-zsh does.
  --   "off":    never check.
  -- Checking is a git fetch at most every update_check_hours, shared by every
  -- ranma, and never prompts for a password or key. A packaged ranma (a
  -- release, the AUR) never checks: its package manager updates it.
  updates = "remind",
  update_check_hours = 24,

  -- ranma inside ranma (over SSH, say). "auto": each ranma marks its terminal's
  -- title, and a ranma that finds another in its focused pane passes it every
  -- key, so the leader and the Alt binds act on the innermost one. The outer
  -- leader reaches the outermost ranma instead, and pressed again, the next one
  -- down. "off": no marking, no passing.
  nested = "auto",
  outer_leader = "ctrl+alt+b",

  -- Name this machine in the terminal's title, so its tab says where you are:
  -- "⧉ ranma@vps · nvim". "ssh": only when the terminal reached this ranma over
  -- SSH; "always"; "never". Whatever runs in the focused pane can name a host
  -- instead: a ranma inside it passes its host out, and a plain `ssh box` names
  -- box, so the tab of a local ranma SSH'd into the VPS says @vps. Only the
  -- innermost host is shown, never a chain. (Needs nested = "auto": with "off"
  -- ranma sets no title at all.)
  title_host = "ssh",

  -- Inside another ranma (over ssh, say), draw with that ranma's [colors]
  -- instead of this theme's: "outer". They are sent when the terminal
  -- attaches, so a theme changed out there shows here at the next attach.
  -- Only colours: borders, styles and the bar's shape stay this theme's, and
  -- a terminal with no ranma around it gets this theme's colours back.
  -- (Needs nested = "auto" on the outer one, and an outer from 2026-10-08 on.)
  -- "inner" is the other way round: while the focused pane holds a ranma
  -- (over ssh, say), the whole frame here takes that ranma's [colors], the
  -- innermost one's in a chain, and gets this theme's back when focus
  -- leaves it. (Needs nested = "auto" here, and an inner from 2026-10-23 on.)
  theme_colors = "own",

  -- A server keeps a snapshot of its sessions, layouts, directories and
  -- commands in ~/.local/state/ranma/servers, written a few seconds after
  -- you do something and as it ends. After a reboot, a new server of the same
  -- name (the first terminal gets server 1) asks whether to bring it back:
  -- Enter types each pane's command and leaves it on the prompt, r runs them,
  -- Esc declines; the restore action brings it back later. "off": no
  -- snapshots, no question. Processes never survive; new ones start.
  restore = "ask",

  -- Pasting into a pane whose program is ssh. upload: a paste that is nothing
  -- but paths of files on this machine (a file dragged onto the terminal, a
  -- path copied as text, a C:\ path under WSL) is copied to the far side
  -- first and the paths there typed instead, so the program across can open
  -- them. A chain of ranmas over ssh passes them along, each one uploading to
  -- the next. image_command: what paste_image (leader v) reads the
  -- clipboard with, a shell command writing PNG to stdout, or a "files"
  -- line and then absolute paths (Android's picker, say), instead of the
  -- platform's: powershell.exe under WSL, osascript on macOS, wl-paste
  -- on Wayland, xclip on X11, which read copied files first.
  -- Toasts (ranma notify, a bell elsewhere): where they stack, top_right,
  -- top_left, bottom_right, bottom_left, top or bottom, and the seconds one
  -- stays unless it says (ranma.toast's timeout). pause_on_hover: while the
  -- pointer is on a toast, none goes; their time runs on when it moves off.
  toasts = {
    position = "top_right",
    timeout = 5,
    pause_on_hover = true,
  },

  paste = {
    upload = true,
  },

  -- What ranma.open_here (openpath's ctrl+click on a far file) opens here at
  -- a far machine's asking without a question, by extension; the file's
  -- bytes must be that kind's too. Any other file is asked about, and only y
  -- opens it. These are the pictures, PDFs, audio and video a viewer shows.
  -- It may also name html, htm, svg, txt, md, json and csv, checked as plain
  -- text; a browser runs an HTML page's or an SVG's scripts, so add them only
  -- if you trust the machines you ssh to. Nothing else can be named.
  open_here_kinds = {
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "avif", "heic",
    "pdf", "mp4", "m4v", "mov", "mkv", "webm", "mp3", "m4a", "flac", "ogg",
    "opus", "wav",
  },

  -- Under WSL, every copy (copy mode, a mouse selection, hints, a program's
  -- OSC 52, ranma.copy) is also set on Windows' clipboard with powershell.exe,
  -- besides going to the terminal as OSC 52, which ConPTY and a busy Windows
  -- clipboard can lose. Not for a terminal attached over ssh, whose clipboard
  -- is elsewhere. Elsewhere than WSL it does nothing.
  windows_clipboard = true,

  -- Outside WSL, with the terminal on this machine, every copy is also set on
  -- this machine's clipboard: wl-copy on Wayland, xclip (else xsel) on X11,
  -- pbcopy on macOS. Terminals that ignore OSC 52 (GNOME Terminal and the
  -- other VTE ones, an xterm not told to allow it) then copy all the same.
  -- Not for a terminal attached over ssh. With none of those tools installed,
  -- the terminal is the only way; `ranma health` says which.
  system_clipboard = true,
}

-- Panes -------------------------------------------------------------------------
ranma.bind("t", "new_pane")
-- Alt+arrow opens the new pane on that side of the focused one, instead of
-- where dwindle would put it: leader, Alt+Down is "open below".
for _, dir in ipairs { "left", "right", "up", "down" } do
  ranma.bind("alt+" .. dir, "new_pane " .. dir)
end
ranma.bind("q", "close_pane")
-- Modes of your own: WM mode with another key table, entered with "mode NAME"
-- (doc/CONFIG.md, "Modes"). For example a resize mode on r:
--   ranma.mode("resize", { binds = { h = "resize left 5", l = "resize right 5" } })
--   ranma.bind("r", "mode resize")
-- Pane numbers (tmux's display-panes): every pane on screen gets a large
-- number; type one to focus that pane, any other key puts them away.
ranma.bind("i", "display_panes")
-- A bar on the left or right as a rail (the theme's bar.side_form) opens into
-- the sidebar, over the panes, until the next key.
ranma.bind("shift+b", "bar toggle", { desc = "open the bar" })
ranma.bind("w", "toggle_floating")
-- Floats are free: they overlap, and new ones cascade from the last. f raises
-- the next one, cycling through the pile.
ranma.bind("f", "cycle_floats")
-- Floats can be sized in percent and snapped to halves, quarters or the middle
-- (a tile is floated first). In the x folder (below): an arrow snaps the pane
-- to that half, c to the middle, z makes it 80% of the screen. The quarters
-- ("snap top_left") and other sizes ("float_size 60 40") are in the palette
-- (leader :), or bind them in the folder: ranma.bind("x q", "snap top_left").
ranma.bind("j", "toggle_split")
-- Every split in the workspace back to equal shares, however it was resized.
ranma.bind("=", "equalize")
-- tmux's preset layouts, applied once to the tiles here: space steps through
-- even-horizontal, even-vertical, main-horizontal, main-vertical and tiled.
-- Bind one directly with "select_layout tiled".
ranma.bind("space", "next_layout")
-- Saved layouts: a workspace's splits with each pane's directory and command.
-- save_layout NAME writes the current workspace to ~/.local/state/ranma/layouts;
-- load_layout NAME brings one back (on an empty workspace it opens the panes
-- and types their commands in), and without a name picks from a list. In the
-- y folder: s saves (asking for a name), l loads (from the list), and w gives
-- this workspace a layout of its own over the `layout` setting (one strip
-- beside dwindle workspaces: "workspace_layout scrolling"; "workspace_layout
-- default" follows the setting again; bare, it picks from a list). The hint
-- lists it under ranma: the layout and panes groups are full at 80x24.
ranma.bind("y", { folder = "layouts", group = "ranma" })
ranma.bind("y s", "save_layout")
ranma.bind("y l", "load_layout")
ranma.bind("y w", "workspace_layout")
-- Or declare one here, a container's panes in its list part:
--   ranma.layout("kumiko", {
--     split = "horizontal",
--     { cwd = "~/projects/kumiko", command = "nvim", size = 2 },
--     { split = "vertical",
--       { cwd = "~/projects/kumiko", command = "yarn run dev" },
--       { cwd = "~/projects/kumiko" } },
--   })
-- `ranma dump-layout` prints the workspace it runs in that way, to paste here.
-- A layout policy of your own goes beside dwindle and master: its function
-- returns a tree of splits (ranma.h side by side, ranma.v stacked), and
-- `ranma layout-preview NAME 120x40 --panes 4` draws it. CONFIG.md has more.
--   ranma.placement("wide-left", function(ws)
--     local p = ws.panes
--     if #p == 1 then return p[1] end
--     local rest = { table.unpack(p, 2) }
--     return ranma.h(0.65, p[1], #rest == 1 and rest[1] or ranma.v(table.unpack(rest)))
--   end)
--   ranma.set { layout = "wide-left" }
-- And t: every theme, each shown as the selection reaches it; Enter keeps it
-- (in settings.toml), Esc puts the old one back.
ranma.bind("y t", "choose_theme", { desc = "themes" })
-- Whole workspaces, also in the y folder: a digit swaps this workspace with
-- that one and follows it (to a number with nothing there, it moves), left
-- and right move it along the row, alt+digit merges its panes into that one,
-- q closes this workspace (asking first when a pane runs something). To close
-- one by number without going there: ctrl+x on it in the workspace switcher,
-- or ":close_workspace 3" in the command palette.
-- Not at the top: the workspaces group is full at 80x24, and sessions taking
-- a row pushes ranma off the hint at 120x35.
for i = 1, 10 do
  local key = tostring(i % 10)
  ranma.bind("y " .. key, "swap_workspace " .. i, { group = "workspace" })
  ranma.bind("y alt+" .. key, "merge_workspace " .. i, { group = "workspace" })
end
ranma.bind("y left", "swap_workspace prev", { group = "workspace" })
ranma.bind("y right", "swap_workspace next", { group = "workspace" })
ranma.bind("y q", "close_workspace", { group = "workspace" })
ranma.bind("alt+return", "fullscreen")
ranma.bind("shift+m", "swap_master")
-- Layout "scrolling" only (elsewhere they say so and do nothing): { and }
-- take the focused pane into the column on that side, or out of its column
-- into a new one; e steps the column through scroll_widths, E (shift+e)
-- makes it full width and back, c centres it. Also, unbound:
-- "column_width prev", "column_width 1/2" or cells, "focus_column first|last".
ranma.bind("{", "consume_or_expel left")
ranma.bind("}", "consume_or_expel right")
ranma.bind("e", "column_width next")
ranma.bind("shift+e", "column_width full")
ranma.bind("c", "center_column")
-- The focused pane's rarer tools are in the x folder: snapping a float (above),
-- synchronized input, r to restart its program (tmux's respawn-pane), l to
-- log it (pipe_pane, below), s to watch it for silence (a toast when a build
-- goes quiet), m for its menu, u to reopen the pane closed last and U to list
-- the panes closed by hand. A closed pane's process is gone: reopening starts
-- a shell in its directory and runs its command again; the list keeps the end
-- of what each one showed (Ctrl+O), for what cannot be started again as it was.
ranma.bind("x", { folder = "pane", group = "panes" })
for dir, side in pairs { left = "left", down = "bottom", up = "top", right = "right" } do
  ranma.bind("x " .. dir, "snap " .. side)
end
ranma.bind("x c", "snap center")
ranma.bind("x z", "float_size 80 80", { desc = "size 80%" })
-- Synchronized input: x a marks the focused pane (⇉ on its border); typing in
-- a marked pane types into every marked pane of the workspace, each as if at
-- its own keyboard (several SSH shells at once, say). x A unmarks all.
ranma.bind("x a", "sync_toggle")
ranma.bind("x shift+a", "sync_clear")
ranma.bind("x r", "respawn_pane")
ranma.bind("x l", "pipe_pane")
ranma.bind("x s", "monitor_silence")
ranma.bind("x m", "pane_menu")
ranma.bind("x u", "reopen_pane", { group = "closed" })
ranma.bind("x shift+u", "closed_panes", { group = "closed" })

-- Groups (tabbed containers)
ranma.bind("g", "toggle_group")
ranma.bind("ctrl+h", "group_prev")
ranma.bind("ctrl+l", "group_next")

-- Focus, resize, move ----------------------------------------------------------
-- resize moves a border of the pane the way the arrow points, as tmux's
-- resize-pane does: the one after it if it has one, else the one before it, so
-- on the right-most pane left grows it. On a floating pane, move shifts it
-- instead of swapping.
-- With the mouse, in any mode: drag a border between panes to resize, drag a
-- pane by its top border to move it (drop it on a side of another pane).
for _, dir in ipairs { "left", "right", "up", "down" } do
  ranma.bind(dir, "focus " .. dir)
  ranma.bind("shift+" .. dir, "resize " .. dir .. " 3")
  ranma.bind("ctrl+shift+" .. dir, "move " .. dir)
end

-- Workspaces --------------------------------------------------------------------
-- The number row, 1-9 then 0 for workspace 10. Alt+digit moves the pane there and
-- follows it. Not Shift+digit: terminals report Shift+1 as the symbol your layout
-- puts on the key ("!", or something else entirely), so it cannot be bound
-- reliably. Alt+digit arrives as the digit on every terminal and layout.
for i = 1, 10 do
  local key = tostring(i % 10)
  ranma.bind(key, "workspace " .. i)
  ranma.bind("alt+" .. key, "move_to_workspace " .. i)
  -- To send a pane away without following it:
  --   ranma.bind("ctrl+" .. key, "move_to_workspace_silent " .. i)
  -- (needs a terminal that reports Ctrl+digit, like kitty with its keyboard protocol)
end
ranma.bind("ctrl+right", "workspace next")
ranma.bind("ctrl+left", "workspace prev")
ranma.bind("ctrl+down", "workspace empty")
-- Back and forth (tmux's last-window and last-pane): "workspace last" goes to
-- the workspace shown before this one, "focus last" to the pane focused before
-- this one here. tmux's keys for them.
ranma.bind("l", "workspace last")
ranma.bind(";", "focus last")

-- Scratchpad (Hyprland's special workspace). Alt+S also shows and hides it
-- without the leader (a global bind, below); in WM mode Alt+S sends the focused
-- pane there instead, the way Alt+digit goes to a workspace outside WM mode and
-- sends the pane there inside it.
ranma.bind("s", "scratchpad_toggle")
ranma.bind("alt+s", "move_to_scratchpad")
ranma.bind("alt+s", "scratchpad_toggle", { global = true })

-- Switchers and sessions ---------------------------------------------------------
-- Sessions are separate sets of workspaces (a project each, say). The session
-- switcher lists them; typing a name that does not exist offers to create it,
-- and Ctrl+R renames the selected one. The keys below follow tmux: ( and ) for
-- the previous and next session, $ to rename.
ranma.bind("tab", "pane_switcher")
ranma.bind("backspace", "session_switcher")
ranma.bind("shift+n", "new_session")
ranma.bind("(", "session prev")
ranma.bind(")", "session next")
-- A session by name: ranma.bind("k", "session kumiko")
ranma.bind("$", "rename_session")
-- A colour per session, so projects look different at a glance: the focused
-- border, the current workspace and the session name take it.
--   ranma.session("kumiko", { accent = "#ff6a6a" })
-- At run time: ranma.bind("ctrl+a", "session_accent #89b4fa"), or "session_accent none".
-- Send the current workspace, whole, to another session and follow it; m asks
-- which (typing a new name makes one). By name: "move_workspace_to_session ai".
ranma.bind("m", "move_workspace_to_session")
-- Names: "," names the focused pane (as tmux's rename-window), overriding the
-- title its program sets; "." names the current workspace, shown as 3:name in
-- the bar. An empty name goes back to none; "unname_workspace 3" clears
-- workspace 3's from a bind or a plugin.
ranma.bind(",", "rename_pane")
ranma.bind(".", "rename_workspace")

-- History ----------------------------------------------------------------------
-- / searches the focused pane's history (what you typed and what it printed),
-- most recent match first. [ enters copy mode without searching. In copy mode:
-- vi motions (hjkl, w b e, 0 $, g G, Ctrl+u/d), v / V / Ctrl+v to select,
-- y or Enter to copy to the system clipboard, / and ? to search, n and N for
-- the next and previous match, q or Esc to leave.
ranma.bind("/", "search")
ranma.bind("[", "copy_mode")

-- Copy mode's own keys: binds with { mode = "copy" }, one key each, to the
-- copy_* actions (copy_move, copy_page, copy_select, copy_yank, copy_search,
-- copy_next, copy_prev, copy_exit). Rebind any; ranma.unbind(key, { mode =
-- "copy" }) frees one, ranma.unbind_all({ mode = "copy" }) all of them, to
-- start copy mode from nothing. A key bound to nothing does nothing there.
for keys, where in pairs {
  h = "left", left = "left", j = "down", down = "down",
  k = "up", up = "up", l = "right", right = "right",
  w = "word_next", b = "word_prev", e = "word_end",
  ["shift+w"] = "bigword_next", ["shift+b"] = "bigword_prev", ["shift+e"] = "bigword_end",
  ["0"] = "line_start", home = "line_start", ["$"] = "line_end", ["end"] = "line_end",
  ["^"] = "first_char", ["%"] = "bracket",
  ["shift+h"] = "screen_top", ["shift+m"] = "screen_middle", ["shift+l"] = "screen_bottom",
  g = "top", ["shift+g"] = "bottom",
} do
  ranma.bind(keys, "copy_move " .. where, { mode = "copy" })
end
for keys, how in pairs {
  ["ctrl+u"] = "half_up", ["ctrl+d"] = "half_down",
  ["ctrl+b"] = "up", ["ctrl+f"] = "down", pageup = "up", pagedown = "down",
} do
  ranma.bind(keys, "copy_page " .. how, { mode = "copy" })
end
ranma.bind("v", "copy_select char", { mode = "copy" })
ranma.bind("shift+v", "copy_select line", { mode = "copy" })
ranma.bind("ctrl+v", "copy_select block", { mode = "copy" })
ranma.bind("y", "copy_yank", { mode = "copy" })
ranma.bind("return", "copy_yank", { mode = "copy" })
ranma.bind("/", "copy_search forward", { mode = "copy" })
ranma.bind("?", "copy_search backward", { mode = "copy" })
ranma.bind("n", "copy_next", { mode = "copy" })
ranma.bind("shift+n", "copy_prev", { mode = "copy" })
for _, key in ipairs { "q", "escape", "ctrl+c" } do
  ranma.bind(key, "copy_exit", { mode = "copy" })
end
-- Links: o labels every link on the focused pane's screen (URLs in the text
-- and OSC 8 links); type a label to copy that link, or type it in capitals
-- to open it with xdg-open (open on macOS). Esc cancels.
ranma.bind("o", "hints")
-- v pastes the files copied on the clipboard (in a file manager), else its
-- image, as paths: into a pane running ssh they are uploaded to the far side
-- first (to $TMPDIR/ranma-paste-UID there), so a program across ssh, like
-- Claude Code, gets paths it can open. Esc cancels
-- an upload. Not bound outside WM mode by default; one key for it:
--   ranma.bind("alt+v", "paste_image", { global = true })
ranma.bind("v", "paste_image")
-- Paste buffers (tmux's choose-buffer and paste-buffer): every copy (copy mode,
-- a link from hints, a program's own OSC 52) is kept, the last 50, in memory
-- only. choose_buffer lists them, newest first, and Enter pastes one;
-- paste_buffer pastes the last ("paste_buffer 3", the third). ] is tmux's;
-- the list is V, beside v, rather than tmux's #, which is Shift+3 and so a
-- different key on every keyboard layout.
ranma.bind("]", "paste_buffer")
ranma.bind("shift+v", "choose_buffer")
-- Logging a pane (tmux's pipe-pane): pipe_pane starts copying what the
-- focused pane's program writes, escapes and all, to
-- ~/.local/state/ranma/logs/pane<ID>-<time>.log, and stops when run again.
-- "pipe_pane <command>" sends it into a command's stdin instead
-- ("pipe_pane grep --line-buffered ERROR >> ~/errors"); "pipe_pane off" stops.
-- It is x l, in the pane folder above.

-- The palette. "?" opens it on the keys (help: every bind, filterable, Enter
-- runs it); ":" on the commands (every action, bound or not; Tab completes one,
-- then type its argument: "move_workspace_to_session ai", "exec htop"). The
-- first character of the query is the mode: typing ":" or "?" there switches,
-- and ">" is ":" for hands used to other palettes. ":!make" runs a shell
-- command in a float that stays when it ends; ":!" alone opens a shell there.
ranma.bind("?", "help")
ranma.bind(":", "command_palette")
-- The settings panel: every option, edited in place and saved to settings.toml.
-- With it (or a plugin's screen) open, moves the keyboard to the panes and back.
-- In the panel, e moves what it saved into your own files: export_settings,
-- "export_settings files" (a module to require) or "export_settings merge"
-- (written into this file and your theme). Unbound; the palette runs it.
ranma.bind("p", "settings")

-- Global binds -------------------------------------------------------------------
-- { global = true } binds a key outside WM mode, with no leader. The program in
-- the pane never sees these keys, so keep them few.
for _, dir in ipairs { "left", "right", "up", "down" } do
  ranma.bind("alt+" .. dir, "focus " .. dir, { global = true })
end
-- Alt+digit switches workspace without the leader. (In WM mode, Alt+digit moves
-- the pane instead; see Workspaces above.) Readline's Alt+digit (a numeric
-- argument) is lost to this; ranma.unbind("alt+1") and so on gives it back.
for i = 1, 10 do
  ranma.bind("alt+" .. tostring(i % 10), "workspace " .. i, { global = true })
end
-- Alt+Shift+arrows moves the focused pane (swaps tiles, shifts floats).
for _, dir in ipairs { "left", "right", "up", "down" } do
  ranma.bind("alt+shift+" .. dir, "move " .. dir, { global = true })
end
-- Alt+Shift+digit sends the pane to a workspace and follows it. A terminal
-- reports Shift+digit as the symbol the keyboard layout puts on the key, so the
-- binds name those symbols. This table covers US and ABNT2 (Brazilian), which
-- differ only on 6; add your layout's symbols if they are not here.
local shifted = {
  ["!"] = 1, ["@"] = 2, ["#"] = 3, ["$"] = 4, ["%"] = 5,
  ["^"] = 6, ["¨"] = 6, ["&"] = 7, ["*"] = 8, ["("] = 9, [")"] = 10,
}
for sym, ws in pairs(shifted) do
  ranma.bind("alt+" .. sym, "move_to_workspace " .. ws, { global = true })
end

-- ranma itself ------------------------------------------------------------------
-- The leader pressed again in WM mode sends it to the program; to put that on
-- another key: ranma.bind("b", "send_leader")
ranma.bind("escape", "exit_mode")
ranma.bind("return", "exit_mode")
ranma.bind("r", "reload_config")
-- Quit ranma (Hyprland's Super+Delete ends the session). It asks first, since
-- every shell in every session closes with it; "quit now" skips the question.
ranma.bind("delete", "quit")
-- Leave this terminal; the server and everything in it keep running, and the
-- next `ranma` (in any terminal) attaches to it again. Closing the terminal
-- does the same.
ranma.bind("d", "detach")
-- The servers (what `ranma ls` lists): Enter moves this terminal to the chosen
-- one, the way `ranma attach NAME` would, and the server you leave keeps
-- running, detached. Ctrl+X kills the selected server, after asking. By name:
-- ranma.bind("2", "attach 2")
ranma.bind("shift+s", "server_switcher")
-- Pull ranma's source and install it, in a floating pane you can watch.
ranma.bind("shift+u", "update")

-- Bar ---------------------------------------------------------------------------
-- Which modules go where. Built in: mode (WM, COPY, SEARCH), session (its name,
-- once there is more than one), workspaces, title (the focused pane's), panes
-- (a count), update (a marker while an update is waiting; click to install),
-- cpu and mem (read from /proc every 2 and 5 seconds: "cpu 12%", "mem 24.1G"),
-- and separator: a rule where you list it, any number of times, a group's
-- included ({ "net", "separator", "disk", "cpu" }). It shows only between two
-- modules that show, and the theme's bar.separator is not drawn beside it.
-- Anything else is defined with ranma.module, below or in your own init.lua.
-- A timed module only ticks while it is in the bar.
ranma.bar {
  left = { "mode", "session", "workspaces" },
  center = { "title" },
  right = { "update", "datetime" },
  -- "large": three rows with thumb-sized chips, for a touch screen.
  size = "normal",
}

-- "occupied" shows only workspaces with panes (and the current one); "all" shows
-- 1-10; a number, that many always (show = 5), and any higher one in use.
-- label = "program" names an unnamed workspace after the program in its focused
-- pane (" 3:nvim ", the shell at its prompt); "number" shows only " 3 ". A name
-- given with rename_workspace (leader .) always wins.
-- nested: a workspace whose focused pane runs a ranma (over SSH, say) shows
-- that ranma's workspaces in brackets, " 2 [1:kumiko 2:notes] ", and the ranma
-- inside draws no bar. "focused" expands only the one you are in; "all" every
-- one holding a ranma; "off" none. nested_format = "theme" draws them, the
-- bracketed ones too, in the theme's workspace formats (dots) rather than
-- " 1:name ".
ranma.module("workspaces", { show = "occupied", label = "program", nested = "focused" })
-- The title in the middle gives way while the focused pane runs a ranma that
-- reports here: it shows the title on its own pane's border. "show" keeps both.
ranma.module("title", { nested = "hide" })

-- Title row -----------------------------------------------------------------------
-- Unset, a pane's title row is the theme's title_format. ranma.titlebar makes
-- it pieces on three sides, as the bar has modules: built in are title, sync
-- (the ⇉ of synced input), badges, index and tabs (a group's tabs, in its row);
-- your own come from ranma.title_piece, and one with an action is a button.
-- The theme fills and rounds the row (colors.title_bg_*, border.title_corner_*).
--   ranma.title_piece("close", { text = " ✕ ", action = "close_pane", priority = 70 })
--   ranma.titlebar { left = { "title" }, right = { "close" } }

-- A narrow bar: any module, built-in or yours, can say how it fits. priority
-- (0-100): on a bar too narrow for everything, the lowest goes first, whole,
-- from whichever side; one with none is only ever cut with "…". A bar group
-- takes one too: { "cpu", "mem", priority = 30 }. max_width cuts its text
-- (cells, or "30%" of the bar), min_width pads it so it does not jiggle.
--   ranma.module("title", { max_width = "30%" })
--   ranma.module("workspaces", { priority = 90 })
--   ranma.module("load", { priority = 10, min_width = 6 })

-- cpu and mem take interval and format ("%s" is the reading):
--   ranma.module("cpu", { interval = 1, format = "CPU %s" })
--   ranma.bar { right = { "cpu", "mem", "update", "datetime" } }

-- A plugin's module, without render or exec: its options, and its text when
-- the plugin offers fields (bar-extras' net offers down, up and iface). A
-- placeholder it does not offer is an error naming the ones it does:
--   ranma.module("net", { format = "{down} │ {up}", priority = 10 })

-- separator takes only its text ("│" unset), drawn in colors.separator and
-- styles.separator; it has no priority, going with the modules beside it:
--   ranma.module("separator", { text = " | " })

-- A module is a Lua function or a shell command. Timed modules tick on the wall
-- clock: interval = 60 fires on the minute, not 60 s after ranma started.
-- While the focus is in a ranma inside this one (over ssh), a module that ranma
-- also has shows its value instead (nested = "follow", the default); "own" keeps
-- this one's, as the clocks do, and "hide" blanks one the ranma inside lacks.
-- A click on a followed module is that ranma's (sent to it unseen, over any
-- modal open there); `ranma.action("module_click docker")` clicks one from a
-- bind.
ranma.module("clock", {
  interval = 60,
  nested = "own",
  render = function() return os.date("%H:%M") end,
  rail = function(width)
    if width < 5 then return { os.date("%H"), os.date("%M") } end
    return os.date("%H:%M")
  end,
})

-- The date and time. To change the format, redefine it in your init.lua with
-- any os.date (strftime) format, e.g. "%Y-%m-%d %H:%M" or "%a %H:%M:%S" (with
-- interval = 1 for seconds).
ranma.module("datetime", {
  interval = 60,
  nested = "own",
  render = function() return os.date("%a %d %b  %H:%M") end,
  -- What it is on a rail (a narrow bar down a side): up to five rows, text or
  -- { text, style = }, given the cells there are. A digit a row, read down:
  --   rail = function() return { (os.date("%H%M"):gsub(".", "%0\n")) } end
  rail = function(width)
    local date = { os.date(width < 5 and "%d" or "%a %d"), style = "dim" }
    if width < 5 then return { os.date("%H"), os.date("%M"), date } end
    date[1] = date[1]:gsub("^(..).*( %d+)$", "%1%2")
    return { os.date("%H:%M"), date }
  end,
})

-- Toasts -------------------------------------------------------------------------
-- From any pane, `ranma notify "text"` (or `ranma notify -u` for urgent) shows a
-- toast in this ranma: `make && ranma notify "build done"`. `ranma action
-- "workspace 3"` runs any action the same way. A bell in a pane you cannot see
-- shows a toast saying where. Click a toast to dismiss it.
--
-- Scripts drive panes the same way: `ranma panes` lists them, `ranma open -P`
-- opens one and prints its id, `ranma send -p ID -e "make"` types into it,
-- `ranma capture -p ID` prints its screen, `ranma wait -p ID` waits for it.
-- `ranma popup -- 'ls | fzf'` runs a picker in a float and prints its answer:
--   cd "$(ranma popup -- 'fd -td . ~/projects | fzf')"
-- `ranma tmux-shim -- claude` gives a program that drives tmux (Claude Code's
-- agent teams) a tmux that opens ranma panes instead.

-- Touch -------------------------------------------------------------------------
-- A phone or tablet in Termux, over SSH (doc/CONFIG.md, "A mobile view"), is
-- mobile.ranma's: the "touch" toolbar, the "mobile" profile, and switching to
-- it while the phone drives the screen. The default hako setup installs it
-- once: x on its row in hako's screen removes it for good on this machine,
-- `{ "masshirodev/mobile.ranma", enabled = false }` in lua/plugins/mobile.lua
-- on every machine, and mobile.follow = false keeps it but stops switching.
-- The phone says what it is with RANMA_MOBILE=1 (SetEnv in Termux's
-- ~/.ssh/config, AcceptEnv RANMA_* in the far sshd).

-- Profiles ----------------------------------------------------------------------
-- Settings and bar sides used over everything above while the profile is in
-- use; anything it does not name stays as set here. Switch with
-- ranma.use_profile(name) in a bind or hook, or the `profile name` action;
-- nil / `profile none` goes back. For example, per terminal:
--
--   ranma.profile("small", { set = { layout = "master" }, bar = { center = {} } })
--   ranma.on("driver_change", function(c)
--     ranma.use_profile(c.cols < 100 and "small" or nil)
--   end)

-- Extending ---------------------------------------------------------------------
-- An action can be a Lua function instead of a string. It runs when the bind
-- fires, and does not end WM mode unless the bind says { exit = true }:
--
--   ranma.bind("c", "exec nvim")
--   ranma.bind("n", function() os.execute("notify-send hello") end, { exit = true })
--
-- { desc = "..." } names a bind in the which-key hint; a Lua function has no
-- action to be named by otherwise:
--
--   ranma.bind("n", function() os.execute("notify-send hi") end, { desc = "say hi" })
--
-- { group = "..." } lists it under a heading of its own, and a folder keeps
-- many keys behind one: leader g opens it, then s runs "g s".
--
--   ranma.bind("h", history_open, { desc = "history", group = "plugins" })
--   ranma.bind("g", { folder = "git" })
--   ranma.bind("g s", "exec lazygit", { desc = "status" })
--   ranma.bind("g b", { folder = "branches" })    -- folders nest
--
-- Inside a bind, hook or module, ranma.action("workspace 2") runs an action,
-- ranma.notify("text") puts a message in the bar, ranma.toast("text",
-- { urgent = true, timeout = 10 }) shows a toast, and ranma.state() returns
-- { workspace, workspaces, focused, title, mode, panes }, and ranma.client()
-- { cols, rows, mobile, remote, outer } for the terminal driving the screen
-- (outer: a ranma runs around it, so this one is nested).
--
-- Hooks run on events, with a table describing it:
--
--   ranma.on("workspace_change", function(ev) ranma.notify("now on " .. ev.workspace) end)
--
-- Events: pane_open, pane_close, focus_change, workspace_change,
-- session_switch, mode_change, config_reload, command_finished (needs a
-- shell that sends OSC 133 marks; doc/CONFIG.md has the zsh lines),
-- driver_change (a terminal started driving the screen; ev.mobile says it is a
-- phone or tablet, from RANMA_MOBILE=1 or `ranma attach --mobile`; ev.outer
-- that a ranma runs around it), copy (ranma put text on the clipboard:
-- ev.text, which is whatever was copied, passwords too, and ev.source),
-- client_focus (the terminal's window gained or lost focus: ev.focused),
-- module_shown and module_hidden (a bar module came on screen or went off),
-- profile_change (another profile came into use: ev.profile, ev.previous).
-- doc/CONFIG.md lists their fields.
--
-- Window rules: float, size or place a pane when its command (for exec panes)
-- or its title matches a glob. Title rules apply once per pane, the first time
-- the title matches.
--
--   ranma.rule { command = "htop*", float = true, size = { 70, 60 } }
--   ranma.rule { title = "*NVIM*", workspace = 2 }
--   ranma.rule { program = "ssh", host = "prod*", name = "PROD", badge = { "!", "prod", "urgent" } }
--   ranma.rule { cwd = "~/work/*", badge = { "w", "work", "dim" } }
--   ranma.rule { program = "ssh", group = "servers" }    -- every ssh pane, tabbed together
--   ranma.rule { host = "prod*", style = { border_active = "#f38ba8", active_bg = "#200000" } }
--
-- Mouse binds: [ctrl+][alt+][shift+]EVENT@TARGET (left, middle, right, double,
-- wheel_up, wheel_down; pane needs ctrl or alt, border, title (the title row,
-- but its buttons; border binds hear it when no title bind does), background).
-- The pane under the pointer is focused first.
--   ranma.mouse("alt+middle@pane", "close_pane")
--   ranma.mouse("double@border", "toggle_floating")
--
-- Modules:
--
--   ranma.module("load", { interval = 5, exec = "cut -d' ' -f1 /proc/loadavg", format = "load %s" })
--   ranma.module("where", { render = function() return "ws " .. ranma.state().workspace end })
--
-- A render function may return { text = "...", style = "urgent" }; styles are
-- normal, dim, accent and urgent, coloured by the theme, and any role the
-- theme declares itself ([roles.git] fg = "#f9e2af": style = "git").
