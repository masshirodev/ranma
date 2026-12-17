---@meta ranma
-- The ranma Lua API as LuaLS annotations: `ranma --dump-types > ranma.d.lua`
-- somewhere your editor's Lua language server reads (a `workspace.library`
-- entry, or next to your plugins), and `ranma.*` completes and is checked.
-- doc/CONFIG.md is the reference this summarises. A test checks this file
-- against the real `ranma` table and event list, so it does not fall behind.

---@class ranma
ranma = {}

---ranma's version.
---@type string
ranma.version = ""

---Whether this build has a capability (CONFIG.md, "Globals", lists them):
---what a plugin asks instead of comparing `ranma.version`. Absent before
---0.3.0, so guard it: `if ranma.has and ranma.has("module.nested") then`.
---@param name string
---@return boolean
function ranma.has(name) end

---The config directory: `$RANMA_CONFIG_DIR`, else `~/.config/ranma`.
---@type string?
ranma.config_dir = nil

-- ---------------------------------------------------------------------------
-- Building the configuration: init.lua and plugins, while they load.
-- ---------------------------------------------------------------------------

---@alias ranma.Layout "dwindle"|"manual"|"master"|"monocle"|"scrolling"

---@class ranma.Settings
---@field leader? string The chord that enters WM mode, e.g. "ctrl+b".
---@field theme? string A theme name: themes/<name>.toml, then the built-ins.
---@field layout? ranma.Layout How new panes are placed.
---@field master_ratio? number With layout "master": the master's share, 0.1-0.9.
---@field scroll_widths? (string|integer)[] With layout "scrolling": the widths column_width next steps through ("1/3" or cells).
---@field scroll_width? string|integer With layout "scrolling": a new column's width.
---@field scroll_min? integer With layout "scrolling": the narrowest column, border included, 20-500.
---@field scroll_center? "never"|"always"|"overflow" With layout "scrolling": when the view centres the focused column.
---@field preserve_split? boolean Keep a split's direction across resizes.
---@field splash? boolean An empty workspace shows the logo and how to start.
---@field shell? string Program for new panes; nil means $SHELL, then /bin/sh.
---@field scrollback_lines? integer Scrollback per pane.
---@field wm_mode? { sticky?: boolean, hint?: number|false, hint_at?: ranma.HintAt }
---@field paste? { upload?: boolean, image_command?: string }
---@field open_here_kinds? string[] The extensions ranma.open_here opens at a far machine's asking without a question: pictures, PDFs, audio and video by default; html, htm, svg, txt, md, json and csv may be added.
---@field mouse? "click"|"hover"|"off"
---@field logs_open? "pager"|"editor" What the logs action opens ranma's log in (the pager by default).
---@field nested_bar? "outer"|"inner" Over ssh into a ranma: this bar ("outer") or that ranma's own ("inner").
---@field profile? string The profile in use when ranma starts (not on a reload or an upgrade).
---@field updates? "remind"|"prompt"|"off"
---@field update_check_hours? number
---@field nested? "auto"|"off"
---@field outer_leader? string
---@field title_host? "ssh"|"always"|"never"
---@field theme_colors? "own"|"outer"|"inner"
---@field restore? "ask"|"off"
---@field pane_idle? number Seconds a printing pane must stay quiet for pane_idle, 0.5-3600.
---@field remain_on_exit? "off"|"failed"|"on" Whether a pane stays when its program ends.
---@field monitor_activity? boolean Mark a workspace that printed while not shown.
---@field monitor_silence? number Seconds a pane watched by monitor_silence must stay quiet, 1-86400.

---Change the settings it names; call it as often as you like.
---@param settings ranma.Settings
function ranma.set(settings) end

---@class ranma.OptionSpec
---@field type "bool"|"int"|"float"|"enum"|"color"|"string"
---@field default any Checked against the type.
---@field name? string Shown in the settings panel; from the key when left out.
---@field desc? string One or two sentences, shown under the list.
---@field min? number For int and float.
---@field max? number
---@field step? number What ←→ in the panel steps by.
---@field slider? boolean Drawn with a slider where there is room (default true).
---@field choices? string[] For enum.

---Declare a plugin's option: `<plugin>.<name>`. It is set with
---`ranma.set { plugin = { name = ... } }`, read with ranma.get, and shown
---in the settings panel under the plugin's name. While loading only.
---@param key string
---@param spec ranma.OptionSpec
function ranma.option(key, spec) end

---Load a package that lives anywhere (Neovim's `:packadd`): its `lua/` goes
---on `require`'s path after your own, and each `plugin/*.lua` is sourced as a
---`pack/*/start/` one is, dropped whole if it fails, with a load budget of its
---own. A relative path is from the config directory; `~/` is home. Loading
---one twice, or a start package, does nothing. While loading only.
---@param dir string
---@return boolean ok Every file loaded.
---@return string? err The first error, or why there is no package.
function ranma.packadd(dir) end

---An option's value in force, by its dotted key: "wm_mode.hint",
---"border.style", "history.max_results". Theme keys only once loaded.
---@param key string
---@return any
function ranma.get(key) end

---@class ranma.BindOpts
---@field exit? boolean Whether WM mode ends after the bind fires; given, it overrides wm_mode.sticky both ways.
---@field global? boolean Looked up outside WM mode, before the program sees the key.
---@field desc? string A short name for the which-key hint, for an action or a function.
---@field group? string The which-key heading it is listed under: a built-in group's name or one of yours.
---@field mode? "copy" A key of copy mode's own, to a copy_* action: one key each, no global or group.

---@class ranma.Folder
---@field folder string Its name: `+name` in the which-key hint, the heading inside it.
---@field group? string The heading it is listed under in its parent.

---Bind keys (in WM mode, or `global`) to an action string, a Lua function,
---or a folder of more keys. "g s" binds s inside the folder on g.
---@param keys string A chord, e.g. "t", "shift+left", "ctrl+alt+b"; chords separated by spaces bind inside folders.
---@param action string|fun()|ranma.Folder
---@param opts? ranma.BindOpts
function ranma.bind(keys, action, opts) end

---@alias ranma.HintAt "bar"|"top_left"|"top_right"|"bottom_left"|"bottom_right"|"center"

---@class ranma.Mode
---@field binds table<string, string|fun()|{ [1]: string|fun(), desc?: string, exit?: boolean }> Its keys: an action, a function, or either with options.
---@field label? string What the bar's mode module says while it is on; the name in capitals by default.
---@field sticky? boolean Stay in it after a bind fires (default true); Esc and Enter leave.
---@field hint_at? ranma.HintAt Where its which-key hint stands; nil follows wm_mode.hint_at.
---@field cursor? "block"|"bar"|"underline" The focused pane's cursor while it is on; nil keeps the program's.
---@field pass? boolean|"modified" Unbound keys: false swallows them (default), "modified" sends those with ctrl/alt/super or that type no character to the program, true sends all.
---@field hint? boolean|number Its which-key pause in seconds (0 to 10); false never shows the hint in it; true or nil follows wm_mode.hint.
---@field on_enter? fun()
---@field on_exit? fun()

---A mode of your own: WM mode with these keys, entered with the action
---"mode NAME". The leader in it goes back to WM mode's keys.
---@param name string
---@param def ranma.Mode
function ranma.mode(name, def) end

---@class ranma.CommandOpts
---@field desc? string Shown beside it in the palette.
---@field args? string What it takes, as the palette shows it: "<name>" (required) or "[n]".
---@field complete? string[]|fun(): string[] Its argument's values, offered as you type it.

---A command in the palette (leader :), run with what follows its name, or nil.
---@param name string Letters, digits, _ - and .; not a built-in action's.
---@param fn fun(arg: string|nil)
---@param opts? ranma.CommandOpts
function ranma.command(name, fn, opts) end

---Drop a bind ("g s" drops one inside a folder); { mode = "copy" } drops copy mode's.
---@param keys string
---@param opts? { mode?: "copy" }
function ranma.unbind(keys, opts) end

---Drop every bind, to start from nothing; { mode = "copy" } drops copy mode's only.
---@param opts? { mode?: "copy" }
function ranma.unbind_all(opts) end

---@alias ranma.Event
---| "pane_open"        # { pane, workspace }
---| "pane_close"       # { pane, workspace }
---| "focus_change"     # { pane, previous }
---| "workspace_change" # { workspace, previous }
---| "session_switch"   # { session, previous }
---| "mode_change"      # { mode }: "wm", "normal", "copy" or a user mode's name
---| "config_reload"    # nothing; runs in the new config
---| "command_finished" # { pane, exit, duration, workspace, visible, title }
---| "driver_change"    # { cols, rows, mobile, remote, outer, previous_mobile }
---| "command_started"  # { pane, workspace, visible, title, command }
---| "cwd_change"       # { pane, workspace, cwd, previous, host }
---| "title_change"     # { pane, workspace, visible, title, previous }
---| "bell"             # { pane, workspace, visible, title }
---| "click"            # { pane, line, col, x, y, button, ctrl, alt, shift }
---| "pane_idle"        # { pane, workspace, visible, title, busy }
---| "hover"            # { pane, line, col, x, y }
---| "option_change"    # { key, value, previous, saved }
---| "copy"             # { text, source, pane }: source is copy_mode, mouse, hints, osc52 or lua
---| "client_focus"     # { focused }: the driving terminal's window gained or lost focus
---| "module_shown"     # { name }: a bar module came on screen
---| "module_hidden"    # { name }: a bar module went off screen
---| "layout_change"    # { workspace, layout, previous }: workspace_layout gave it a layout
---| "pane_resize"      # { pane, cols, rows }: its terminal's size changed, settled
---| "screen_change"    # { pane, workspace, visible, alt }: onto the alternate screen (a full-screen program) or back
---| "float_change"     # { pane, floating }: it floated, or was tiled again
---| "workspace_rename" # { workspace, name, previous }: named, renamed, or cleared (nil)
---| "before_close"     # { pane, workspace, title, program }: return false to keep the pane
---| "profile_change"   # { profile, previous }: another profile came into use (nil for none)
---| `user:${string}`   # a plugin's own event: what ranma.emit passed

---Run `fn` on an event. A plugin's own events are named "user:<name>".
---@param event ranma.Event|string
---@param fn fun(ev: table)
function ranma.on(event, fn) end

---A table inside a bar side: its modules as one pill, on the ground of the
---role `style` names, with the theme's bar.group_separator between them.
---@class ranma.BarGroup: { [integer]: string }
---@field style? string The role the pill stands on.
---@field priority? integer 0-100: on a bar too narrow for everything, the lowest group goes first, whole.

---@class ranma.Bar
---@field left? (string|ranma.BarGroup)[] Module names, "separator" for a rule between two shown modules, and groups: a table of names is one pill.
---@field center? (string|ranma.BarGroup)[]
---@field right? (string|ranma.BarGroup)[]
---@field size? "normal"|"large"
---@field center_min? integer Cells held for the centre before the sides share the rest.

---Lay the bar out: the sides it names change.
---@param bar ranma.Bar
function ranma.bar(bar) end

---@class ranma.Module
---@field render? fun(): (string|{ text: string, style?: "normal"|"dim"|"accent"|"urgent" }|table<string, string|number>|nil) With fields, a table of them.
---@field on_click? fun() Called when the module is clicked.
---@field exec? string A shell command; its first line is the text.
---@field fields? string[] For render: the names of the values it returns, shown through format. render then returns a table of them (plus style).
---@field format? string For exec: %s is the output line. For render with fields: the default text, a format naming them ("↓ {down}  ↑ {up}"). With neither render nor exec, replaces the format of a module defined elsewhere.
---@field interval? number Seconds between runs (required for exec).
---@field timeout? number For exec: seconds a run may take before it is killed (5 by default).
---@field nested? "follow"|"own"|"hide" Whose value it shows while the focus is in a ranma inside this one.
---@field style? string The role it stands on: a pill of that role's ground.
---@field hover_style? string The role of its text while the pointer is over it.
---@field priority? integer 0-100: on a bar too narrow for everything, the lowest goes first, whole. Unset, never dropped, only cut.
---@field min_width? integer|string Cells (or "N%" of the bar) its text is padded to.
---@field max_width? integer|string Cells (or "N%" of the bar) its text is cut to, with an ellipsis.
---@field icon? string A glyph of one or two cells: its head on a rail, before its text in a sidebar.
---@field rail? "stack"|"value"|"icon"|"hide"|fun(width: integer, text: string): (string|{ [1]: string, style?: string }|(string|{ [1]: string, style?: string })[]|nil) What it is on a rail; a function returns up to five rows.
---@field rail_format? string Its value rows on a rail: of its fields ("{down}\n{up}"), or with %s for an exec or system module's value.
---@field tooltip? fun(): { title?: string, lines?: table[]|string[], keys?: string[][] }|nil What its tooltip on a rail adds.
---@field click_hint? string What a click does, for that tooltip.

---Define a bar module, or configure a built-in one.
---@param name string
---@param def ranma.Module|table
function ranma.module(name, def) end

---@class ranma.Titlebar
---@field left? (string|table)[] Piece names: built-ins (title, sync, badges, index, tabs, icon), badge:<owner> for one owner's badge, or ranma.title_piece's; a table of names (with style = "role") is one pill.
---@field center? (string|table)[]
---@field right? (string|table)[]

---Lay a pane's title row out from pieces: the sides it names change.
---@param titlebar ranma.Titlebar
function ranma.titlebar(titlebar) end

---@class ranma.TitlePiece
---@field render? fun(pane: ranma.Pane): (string|{ text: string, style?: string }|nil) Run per pane on screen when its state changes; nil hides it there.
---@field text? string A fixed text instead of render (a button's glyph).
---@field style? string A role: normal, dim, accent, urgent, or the theme's own.
---@field hover_style? string The role while the pointer is over it.
---@field action? string|fun(e: { pane: integer, x: integer, y: integer, workspace: integer }) A plain left press runs it: a button.
---@field on_click? fun(e: { pane: integer, x: integer, y: integer, workspace: integer })
---@field interval? number Seconds between runs of render, while a pane showing it is on screen.
---@field priority? integer 0-100: how long it stays as the pane narrows (40 by default; close is 70 in the docs).

---Something more for hints (leader o) to label: what the regex matches on a
---line. A label typed in lower case runs `action` (copy unless given); in
---capitals it opens.
---@param regex string
---@param opts? { action?: "copy"|"open"|"paste"|fun(e: { text: string, pane: integer }) }
function ranma.hint_pattern(regex, opts) end

---Define a piece of the title row.
---@param name string
---@param def ranma.TitlePiece
function ranma.title_piece(name, def) end

---Declare a badge owner your plugin passes to pane:badge, while loading, so
---a title row may place that badge by name: `badge:<owner>`. Declaring the
---same owner twice is fine. `ranma.has("badge_owner")`.
---@param owner string One word: `"ports"`, `"kizuna.mail"`.
function ranma.badge_owner(owner) end

---@class ranma.Rule
---@field command? string Glob against an exec pane's command.
---@field title? string Glob against the pane's title.
---@field float? boolean
---@field size? integer[] { width%, height% }
---@field workspace? integer
---@field silent? boolean

---A window rule: every matching rule applies, later ones last.
---@param rule ranma.Rule
function ranma.rule(rule) end

---A mouse bind: "[ctrl+][alt+][shift+]EVENT@TARGET", events left, middle,
---right, double, wheel_up, wheel_down; targets pane (needs ctrl or alt),
---border (not a plain left), background. The pane under the pointer is
---focused first; the bind takes the press.
---@param spec string
---@param action string|fun(e: { pane: integer?, x: integer, y: integer, workspace: integer })
function ranma.mouse(spec, action) end

---A session's options.
---@param name string
---@param opts { accent?: string }
function ranma.session(name, opts) end

---Overrides used over the base configuration while the profile is in use.
---@param name string
---theme.base names a theme file to build over. setup runs last, in a load
---made for the profile, so switching to or from one with it reloads.
---@param def { set?: ranma.Settings, bar?: ranma.Bar, titlebar?: ranma.Titlebar, toolbars?: string[], theme?: table, setup?: fun() }
function ranma.profile(name, def) end

---@class ranma.Toolbar
---@field position? "top"|"bottom"|"beside"
---@field size? "normal"|"large"
---@field show? boolean
---@field buttons { [1]: string, [2]: string|fun(), text?: string }[]

---A row of buttons: { label, action, text = "..." }.
---@param name string
---@param def ranma.Toolbar
function ranma.toolbar(name, def) end

---A pane (cwd, command) or a container (split or group, and children in the
---list part). `ranma dump-layout` prints a workspace as one.
---@class ranma.LayoutNode
---@field split? "horizontal"|"vertical" A container: side by side or stacked.
---@field group? boolean A container: one child shown at a time, under tabs.
---@field size? number Its share among its siblings, as a weight; 1 when left out.
---@field scroll? boolean The root of a strip (layout "scrolling"): its children are columns.
---@field width? string|integer A strip column's width: "1/2", or cells.
---@field cwd? string A pane: where its shell starts; "~" is home.
---@field command? string A pane: typed into its shell once it starts.
---@field [integer] ranma.LayoutNode

---A layout for `load_layout NAME`.
---@param name string
---@param def ranma.LayoutNode
function ranma.layout(name, def) end

---What a placement's function gets.
---@class ranma.PlacementWorkspace
---@field panes integer[] The tiled panes' ids, in their current order.
---@field focused integer? The focused pane.
---@field width integer The area, in cells.
---@field height integer
---@field workspace integer
---@field state table Kept between calls for this workspace, until a reload.
---@field message string? A resize or move key as its action text ("resize right 4"), or nil.

---A tree of splits: a pane id, or { split = "h"|"v", ratio = 0.05-0.95 (two children only), child, child, ... }.
---@alias ranma.PlacementTree integer|table

---A layout policy of your own, chosen as the built-ins are (layout, workspace_layout):
---the function returns the tree for a workspace, or nil to keep it. Runs on
---structural change only; a bad tree falls back to dwindle with a toast.
---@param name string Not a built-in layout's name.
---@param fn fun(ws: ranma.PlacementWorkspace): ranma.PlacementTree?
function ranma.placement(name, fn) end

---Side by side: ranma.h(a, b, ...) equally, ranma.h(0.6, a, b) with a taking 60%.
---@return table
function ranma.h(...) end

---Stacked, as ranma.h.
---@return table
function ranma.v(...) end

-- ---------------------------------------------------------------------------
-- At run time: inside binds, hooks, modules, timers and spawn callbacks.
-- ---------------------------------------------------------------------------

---Run an action, as a bind would, once the function returns.
---@param action string e.g. "workspace 3"
function ranma.action(action) end

---@class ranma.OpenSpec
---@field command? string A command line for the shell; the shell when left out.
---@field cwd? string Absolute, or from `~/`; the focused pane's directory when left out.
---@field name? string
---@field session? string Switched to, and made if there is none.
---@field workspace? integer|"next"|"prev"|"empty"
---@field workspace_name? string
---@field accent? string The session's colour, as `session_accent`.
---@field background? boolean Leave focus where it is.
---@field beside? integer A pane id: open beside it, in its session and workspace.
---@field side? "left"|"right"|"up"|"down" With `beside`; right when left out.
---@field float? integer[]|integer `{ width, height }` in percent (10-100), or one number for both: straight into the floating layer, centred.

---Open a pane, as `ranma open` does, once the function returns (in order with
---`ranma.action`). A float never splits the tiles to make room.
---@param spec ranma.OpenSpec
function ranma.open(spec) end

---A message in the bar (a toast while no bar is on screen).
---@param text string
function ranma.notify(text) end

---JSON, for plugins that read command-line tools' output.
ranma.json = {}

---JSON null decodes to nil (a null key is absent; an array with nulls has holes).
---@param text string
---@return any
function ranma.json.decode(text) end

---@param value any
---@return string
function ranma.json.encode(value) end

---Put text on the clipboard of the terminal driving ranma (OSC 52, as
---copy mode's yank does), over SSH too.
---@param text string
function ranma.copy(text) end

---Open a file of this machine (an absolute path) with the desktop's opener on
---the machine at the keyboard: fetched over ssh by the ranma around this one
---when there is one. A kind not in `open_here_kinds` (pictures, PDFs, audio
---and video unless set) is asked about first; a failure is a toast.
---`ranma.has("open_here")`.
---@param path string
function ranma.open_here(path) end

---Copy a file of this machine (an absolute path) into the Downloads folder of
---the machine at the keyboard and open that folder there: fetched over ssh by
---the ranma around this one when there is one. Any file, never overwriting
---one already there; a toast says where it went, or why not.
---`ranma.has("download_here")`.
---@param path string
function ranma.download_here(path) end

---Hold back the reloads a file change sets off (a plugin about to rewrite
---its files); `release_reload` lets one go if any came. A reload asked for
---still goes at once. Let go by itself after 10 minutes.
---`ranma.has("hold_reload")`.
---@param name string
function ranma.hold_reload(name) end

---@param name string
function ranma.release_reload(name) end

---Whether a screen opened with this `id` and `keep` waits, kept over the
---reload, for `ranma.screen` to take it back. `ranma.has("screen.keep")`.
---@param id string
---@return boolean
function ranma.screen_kept(id) end

---Run a bar module again now (data fetched in the background shows at once).
---@param name string
function ranma.refresh_module(name) end

---Whether a bar module is on screen now (placed, with a bar showing).
---@param name string
---@return boolean
function ranma.module_shown(name) end

---A toast. `on_click` runs when it is clicked (after it is dismissed);
---`ranma.has("toast.on_click")`. `icon` goes before the text in the style
---`icon_style` names (a role of the theme, or normal, dim, accent, urgent;
---accent unset), `detail` under it in the dim colour; `ranma.has("toast.icon")`,
---`ranma.has("toast.detail")`.
---@param text string
---@param opts? { urgent?: boolean, timeout?: number, on_click?: fun(), icon?: string, icon_style?: string, detail?: string }
function ranma.toast(text, opts) end

---@class ranma.State
---@field session string
---@field sessions string[]
---@field workspace integer 0 while the scratchpad shows.
---@field workspaces integer[]
---@field names table<integer, string> the session's named workspaces
---@field hidden integer[] its hidden workspaces (hide_workspace)
---@field modules string[] the bar modules on screen
---@field profile string? the profile in use
---@field fullscreen boolean the current workspace is fullscreen
---@field layout string its layout
---@field own_layout boolean the layout is its own (workspace_layout), not the setting
---@field focused integer?
---@field title string
---@field mode "wm"|"normal"|"copy"
---@field panes integer

---A snapshot of ranma now.
---@return ranma.State
function ranma.state() end

---Every layout load_layout takes: init.lua's, then saved ones.
---@return { name: string, saved: boolean }[]
function ranma.layouts() end

---@class ranma.Client
---@field cols integer
---@field rows integer
---@field mobile boolean
---@field remote boolean
---@field outer boolean
---@field focused boolean its window has the desktop's focus (true until the terminal reports otherwise)

---The terminal driving the screen.
---@return ranma.Client
function ranma.client() end

---Use a profile, or nil for none.
---@param name string?
function ranma.use_profile(name) end

---@class ranma.ProfileInfo
---@field name string
---@field active boolean it is the profile in use
---@field reloads boolean it has a setup: switching to or from it reloads
---@field source string? the file whose ranma.profile call declared it (the last, if several did)
---@field line integer? the line of that call
---@field set? table as declared
---@field bar? table as declared, its shorthands written out
---@field titlebar? table
---@field toolbars? string[]
---@field theme? table

---Every declared profile, sorted by name. `ranma.has("profiles")`.
---@return ranma.ProfileInfo[]
function ranma.profiles() end

---@class ranma.Hit
---@field line integer
---@field col integer
---@field end_line integer
---@field end_col integer
---@field text string

---@class ranma.Pane
---@field id integer
---@field session string
---@field workspace integer 0 is the scratchpad.
---@field workspace_name string? its workspace's name
---@field focused boolean
---@field visible boolean
---@field floating boolean
---@field title string
---@field cols integer
---@field rows integer
---@field index integer? Its place in its workspace, from 1.
---@field zoomed boolean It fills its workspace.
---@field synced boolean It takes synchronized input.
---@field urgent boolean It rang the bell (or went quiet) since it was last focused.
---@field vars table A table of your own for this pane.
local Pane = {}

---The first and last line that exist: -history, rows - 1.
---@return integer first, integer last
function Pane:range() end

---Where the program's cursor is, and the line it stands on: `text` is that
---line with its soft-wrapped rows joined (from row `start`), `offset` the
---characters of it before the cursor (one arrow each; `col` counts cells),
---and `input` what was typed at a shell prompt (OSC 133 B), as characters
---from..to of `text`, or nil.
---@return { line: integer, col: integer, visible: boolean, shape: "block"|"underline"|"bar"|"hollow"|"hidden", text: string, start: integer, offset: integer, input: { from: integer, to: integer }? }
function Pane:cursor() end

---Whether the program is on the alternate screen: a full-screen program.
---@return boolean
function Pane:alt_screen() end

---Lines first to last (default: the screen); 0 is the screen's top row.
---@param first? integer
---@param last? integer
---@return string[]
function Pane:lines(first, last) end

---Matches of a regex over the screen and scrollback, newest first.
---@param pattern string
---@param opts? { limit?: integer }
---@return ranma.Hit[]
function Pane:search(pattern, opts) end

---@return string?
function Pane:cwd() end

---@return string?
function Pane:program() end

---@return boolean
function Pane:alive() end

function Pane:focus() end
function Pane:close() end

---@param name? string
function Pane:rename(name) end

---Type text; a newline is Enter.
---@param text string
function Pane:send(text) end

---Paste text, bracketed if the program asked.
---@param text string
function Pane:paste(text) end

---Press keys, spelled as in binds.
---@param ... string
function Pane:keys(...) end

---@param line integer
function Pane:scroll_to(line) end

---Hear when a regex newly matches on the pane's screen: a prompt appearing
---("Do you want to proceed?"). Looked at 100 ms after output, over the
---screen only; a match that stays (or scrolls up a row) fires once, one that
---goes and comes back fires again. Returns an id for ranma.unwatch.
---@param pattern string
---@param fn fun(ev: { pane: integer, line: integer, col: integer, text: string, row: string })
---@return integer id
function Pane:watch(pattern, fn) end

---The link under a cell (a URL in the text, or an OSC 8 link), whole. `text`
---is what it is drawn as; use it rather than slicing a row by `col`, which
---counts cells, not the bytes a Lua string is indexed by.
---@param line integer
---@param col integer
---@return { url: string, line: integer, col: integer, span: integer, text: string }?
function Pane:link_at(line, col) end

---Each command whose prompt is still in the scrollback, oldest first, from the
---shell's OSC 133 marks: the line its prompt starts on, its command line
---(OSC 133 B, else the prompt's line), its output (C; = finished when it
---printed nothing) and where it finished
---(D: the line the next prompt starts on), with its exit status. Lines as
---:lines() numbers them. Empty for a shell that sends no marks.
---@return { prompt: integer, command: integer, output: integer?, finished: integer?, exit: integer? }[]
function Pane:marks() end

---This plugin's badge on the pane's border, after its title; no glyph takes
---it off. One per owner per pane, in the order owners first set one.
---@param owner string The plugin's name.
---@param glyph? string One or two characters: the meaning without colour (? ● ✓ ✗).
---@param word? string Up to 12 characters; the first thing to go on a narrow pane.
---@param role? ranma.Role
function Pane:badge(owner, glyph, word, role) end

---The pane's own looks over the theme: its border, title, ground and palette
---(not gaps or the bar). Kept until it closes; a later call replaces the keys
---it names; no argument clears them all.
---@param looks? ranma.PaneLooks
function Pane:style(looks) end

---@class ranma.PaneLooks
---@field border_active? string
---@field border_inactive? string
---@field border_floating? string
---@field border_active_gradient? string[]
---@field border_inactive_gradient? string[]
---@field border_floating_gradient? string[]
---@field gradient_angle? integer 0-359
---@field border_style? "rounded"|"plain"|"thick"|"double"|"ascii"|"custom"
---@field floating_style? "rounded"|"plain"|"thick"|"double"|"ascii"|"custom"
---@field border_chars? string Six one-cell characters.
---@field title? "top"|"bottom"|"off"
---@field title_align? "left"|"center"|"right"
---@field title_format? string {title}, {index}, {program}, {cwd}
---@field indicator? "none"|"arrows"
---@field title_style? string[] Attributes: bold, dim, italic, underline, reverse, strikethrough.
---@field title_active_style? string[]
---@field active_bg? string
---@field inactive_bg? string
---@field dim_unfocused? number 0-1
---@field palette? table<string, string> color0-color15, foreground, background: "#rrggbb".

---Focus it and enter copy mode with the cursor there.
---@param line? integer
---@param col? integer
function Pane:copy_mode(line, col) end

---A handle on pane `id`, or on the focused pane.
---@param id? integer
---@return ranma.Pane?
function ranma.pane(id) end

---Every pane, in every session.
---@return ranma.Pane[]
function ranma.panes() end

---@class ranma.PickerItem
---@field label string What is shown and matched.
---@field detail? string Shown dimmed after it, not matched.

---@class ranma.Picker
---@field title? string
---@field items (string|ranma.PickerItem)[] Up to 10000; any other fields of an item come back with it.
---@field on_select fun(item: string|ranma.PickerItem, query: string)
---@field on_cancel? fun()

---A filtered list, drawn as ranma's own switchers are.
---@param spec ranma.Picker
function ranma.picker(spec) end

---@class ranma.Input
---@field title? string
---@field text? string What the line starts with.
---@field on_submit fun(text: string)
---@field on_cancel? fun()

---A one-line prompt.
---@param spec ranma.Input
function ranma.input(spec) end

---@alias ranma.Role "normal"|"dim"|"accent"|"urgent"

---A row's value: text (in a role), one of the settings panel's shapes, or a
---task's meter: `{ meter = 0.6, text = "fetch" }`, or `{ text = "build", time = "0:04" }`
---when there is no fraction.
---@alias ranma.Value string|{ [1]: string, [2]: ranma.Role? }|{ choice: string }|{ toggle: boolean }|{ slider: number, text?: string }|{ swatch: string }|{ field: string }|{ meter: number, text?: string }|{ time: string, text?: string }

---A key and its label, and the function it runs (called with the selected
---row's id). `all` pairs it with an all-rows form, drawn once as `u/U update`.
---@alias ranma.ScreenKey { [1]: string, [2]: string, [3]: fun(row_id: string?)?, all?: { [1]: string, [2]: fun(row_id: string?)? } }

---An ask's answer: a key, its label, the function (called with the selected
---row's id and, with an input line, the text typed), and the key's role.
---`esc` may be named, for its label and function.
---@alias ranma.AskKey { [1]: string, [2]: string, [3]: fun(row_id: string?, text: string?)?, role?: ranma.Role }

---@class ranma.Ask
---@field blocks? ranma.Block[] The question, in the detail area: text, facts, progress, logs.
---@field keys ranma.AskKey[] The answers; only they and esc work while it stands.
---@field input? { prefix?: string, text?: string } A line typed in the filter's place.

---A block of a screen. The first field is its kind:
---{ "heading", text, tag?, count?, id?, fold?, keys?, detail?, group? }  (id: selectable; fold: enter folds it)
---{ "row", id=, name=, mark={ glyph, role }, note=, value=, select=false, keys={ ranma.ScreenKey }, detail={ blocks }, on_change=fun(dir: 1|-1), on_edit=fun(text), group= }
---{ "text", text, role?, strong?, max? }
---{ "facts", { label, value, role?, strong? }, ... }
---{ "progress", label?, frac=0..1, num? }
---{ "log", lines={ "text" | { { "text", "hit"|"num"|"strong"? }, ... } }, n?, at? (from 1) }
---{ "separator" }   { "space" }
---@alias ranma.Block table

---@class ranma.ScreenSpec
---@field title string
---@field chip? string Up to 6 letters for the bar; the title in capitals when left out.
---@field filter? "names"|"plugin"|false `/`: ranma filters the names, or on_query answers.
---@field on_query? fun(query: string) For filter = "plugin": called 150 ms after typing stops.
---@field detail? integer The detail area's preferred height (default 3).
---@field status? { [1]: string, [2]: ranma.Role? } On the top edge, right.
---@field subtitle? string The first row, when there is no filter.
---@field count? string|integer The first row, right.
---@field keys? ranma.ScreenKey[] Keys for the whole screen.
---@field card? { [1]: string, [2]: string, [3]: string? }[] The keys card: key, what it does, the state it is for.
---@field options? boolean `o` opens settings on this plugin's options.
---@field group? string Which options group `o` shows (the title when left out).
---@field query? string The filter it opens with (a pattern a prompt asked for); `/` edits it.
---@field body? ranma.Block[]
---@field empty? string What an empty body says.
---@field on_close? fun() The user (or another screen) closed it.
---@field id? string Its name: `ranma.screen` with the id of an open screen takes it over in place.
---@field keep? boolean Stay over a reload until the new Lua takes it back by `id` (about 2 s).
---@field rule? string|{ [1]: string, [2]: ranma.Role? }[] A line of status in the rule above the keys.
---@field rule_keys? { [1]: string, [2]: string }[] Keys named on that rule's right.
---@field footer? string A dim sentence in the keys' place.

---@class ranma.Screen
local Screen = {}

---Change what it names: title, query, status, subtitle, count, body, keys,
---card, on_query, on_close, rule, rule_keys, footer, select (a row's id). The
---selection follows its row's id. A field left out stays; status, subtitle,
---count, rule or footer = false clears it.
---@param t table
function Screen:set(t) end

---Ask something in the detail area, answered from the footer; nil takes it
---down. Every destructive thing a plugin does should go through one.
---@param ask ranma.Ask?
function Screen:ask(ask) end

---A view over this one (a log, one item of a list): esc comes back, with the
---selection kept, and calls on_back. One level deep.
---@param t { body?: ranma.Block[], subtitle?: string, count?: string|integer, status?: { [1]: string, [2]: ranma.Role? }, keys?: ranma.ScreenKey[], card?: table, filter?: "names"|"plugin"|false, on_query?: fun(query: string), on_back?: fun() }
function Screen:push(t) end

---Back from a push.
function Screen:pop() end

---Close it (on_close is not called: the plugin knows).
function Screen:close() end

---Open a screen in the settings panel's place, floating over the workspace.
---One at a time: it closes settings (which asks about unsaved edits) or the
---screen before it.
---@param spec ranma.ScreenSpec
---@return ranma.Screen
function ranma.screen(spec) end

---Stop a pane:watch.
---@param id integer
function ranma.unwatch(id) end

---A tooltip anchored to a span of a pane's cells (a link, as pane:link_at
---gives it), or nil to take it down. It goes on any key, when the pointer
---leaves the span, or when the pane scrolls; it takes no keys.
---The anchor may be a module of the bar instead: { bar = "name" }.
---@param anchor { pane?: integer, line: integer, col: integer, span?: integer }|{ bar: string }|nil
---@param content? { title?: string, lines?: (string|{ [1]: string, [2]: ranma.Role?, strong?: boolean }[])[], keys?: { [1]: string, [2]: string }[] }
function ranma.tooltip(anchor, content) end

---Call every ranma.on("user:<name>") listener with `data`, there and then.
---@param name string
---@param data any
function ranma.emit(name, data) end

---Run `fn` once, `ms` from now. Works while loading too.
---@param ms number
---@param fn fun()
---@return integer id
function ranma.defer(ms, fn) end

---Run `fn` every `ms` (at least 50). Works while loading too.
---@param ms number
---@param fn fun()
---@return integer id
function ranma.every(ms, fn) end

---Stop a timer; says whether there was one.
---@param id integer
---@return boolean
function ranma.cancel(id) end

---@class ranma.Exit
---@field id integer
---@field code integer?
---@field signal integer?
---@field stdout string? All of it, unless on_line read it.
---@field stderr string
---@field error string? It could not start, or timed out.

---@class ranma.SpawnOpts
---@field cwd? string
---@field timeout? number Seconds before its process group is killed.
---@field on_line? fun(line: string)
---@field on_exit? fun(result: ranma.Exit)

---Run a process in the background: a list of words, or a string for /bin/sh -c.
---@param cmd string|string[]
---@param opts? ranma.SpawnOpts
---@return integer id
function ranma.spawn(cmd, opts) end

---SIGTERM to a spawned job's process group; says whether it still ran.
---@param id integer
---@return boolean
function ranma.kill(id) end

---@class ranma.Store
local Store = {}

---@param key string
---@return any
function Store:get(key) end

---Keep a value (nil forgets it); written to disk now.
---@param key string
---@param value any
function Store:set(key, value) end

---@return string[]
function Store:keys() end

---A plugin's state on disk, across reloads and upgrades. Works while loading too.
---@param name string
---@return ranma.Store
function ranma.store(name) end
