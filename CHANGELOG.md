# Changelog

What each release changes for someone upgrading to it. The format is
[Keep a Changelog 1.1](https://keepachangelog.com/en/1.1.0/), with a
**Breaking** section first in any release that has one: it says what to change
in your `init.lua`, theme or plugin. Versions follow doc/DESIGN.md, "What a
release promises not to break": a patch breaks nothing, a minor may rename (the
old name still read, with a warning, listed under Deprecated) or, rarely,
remove (listed under Breaking).

Each release's section is its release notes (`scripts/changelog.sh`). The
commit log has the detail.

## [Unreleased]

## [0.8.0] - 2026-12-31

### Added

- The bar on the left or right: `bar.position = "left"` or `"right"` in the theme makes it a column beside the panes, `left`, `center` and `right` of `ranma.bar` its top, middle and bottom. `bar.side_form` is `rail` (icons over short values, with tooltips), `sidebar`, or `open`, a rail that opens into the sidebar, over the panes, while the pointer rests on it. A nested ranma's workspaces hang under the one that holds it, and the theme's pills and arrows apply. A terminal too small for it gets the bar at the bottom. New theme keys: `bar.side_form`, `rail_width`, `sidebar_width`, `side_min_panes`, `side_min_rows`, `side_title_lines`, `edge`, `glyphs`, `[bar.icons]`, and `colors.bar_edge`. New settings: `bar_open_delay`, `bar_close_delay`, `bar_tooltip_delay`. (c525)
- `ranma.module` takes `icon`, `rail`, `rail_format`, `tooltip` and `click_hint`: what a module is on a rail, and what its tooltip says (`ranma.has("module.rail")`). `ranma.tooltip({ bar = "name" }, ...)` puts a tooltip on a bar module. (c525)
- The `bar open`, `bar close` and `bar toggle` actions, `shift+b` in WM mode: a rail opened by a key, until the next one. (c525)
- Whole workspaces move: `swap_workspace N` swaps the current workspace (panes, name, layout) with workspace N and follows it, or moves it there when N is free; `swap_workspace next|prev` moves it along the row. `merge_workspace N` moves every pane of it into N. In the `y` folder: `y 1-0`, `y ←→`, `y alt+1-0`. (c528)
- A workspace can be closed whole. `close_workspace N` closes every pane in workspace N, then its name and layout, and leaves you where you are; without N it closes the current one (`leader y q`). `Ctrl+X` in the workspace switcher closes the selected one. It asks first when a pane runs something other than its shell, naming the programs, or when closing would end ranma. A `before_close` hook can keep a pane, and `reopen_pane` brings back what closed. (c558)
- The key hint folds a family of keys given a `group` of their own into one row (`ctrl+1-0 swap with`), as it already did for ungrouped ones; until now each stood alone. (c528)
- A closed pane can be reopened. `reopen_pane` (`leader x u`) opens the pane closed last with `close_pane` again: a new shell in its directory, its command run again, its name put back. `closed_panes` (`leader x U`) lists the last 50, across servers, with their command, directory and age; Enter reopens one, Ctrl+O shows the end of what it showed, for a pane whose command does not bring it back as it was. Kept in `~/.local/state/ranma/closed/`. (c527)
- `ranma.open_here` (openpath's ctrl+click on a far file) asks before opening a file it used to refuse: one of a kind not in the new `open_here_kinds` setting, one whose bytes are not what its name says, one with no extension. The question names the file, the host and why, and warns when it looks like a script or a program. Only `y` opens it, and the keys of its first 0.6 seconds are dropped, since it comes up while you may be typing. `open_here_kinds` lists what opens without a question: by default the pictures, PDFs, audio and video it always took; `html`, `htm`, `svg`, `txt`, `md`, `json` and `csv` may be added, checked as plain text. Only the ranma at the keyboard asks or judges. (c530)
- Several backgrounds. The theme's `background.art` takes a list (`art = ["cat", "dots", "waves"]`), and `background.pick` says which workspace shows which: `workspace` (the default) deals them out by number, `random` shows one drawn at random everywhere, `random_each` gives each workspace its own random one. `[background.workspaces]` sets a workspace's own (`3 = "cat"`, or `"none"` for no background there). The draw is made at start and kept across reloads; the new `background_shuffle` action draws again, and `ranma.every(30 * 60 * 1000, function() ranma.action("background_shuffle") end)` (every half hour) rotates them. (c523)
- An upload (a paste into a pane running ssh) or a download across ssh (`open_here`, `download_here`) keeps its toast up for as long as it runs, with a progress bar and the count (`██████░░░░  60% 3.0/5.0 MB`). It used to say so for three seconds, however long it took. When it ends, the same toast says it went (`uploaded to vps`, `downloaded to ~/Downloads/a.pdf`) or why not.
- An upload no longer holds up the whole screen. Only what you type into the pane it is for waits for its path; other panes, other workspaces, the leader and global binds work meanwhile, and the path still lands in that pane wherever you have gone. Esc cancels it only when typed there. Two panes can upload at once.
- A latched modifier (`latch ctrl`, a touch toolbar's ⌃) also goes with the next tap in a pane's text, so a phone can ctrl+click: openpath's ctrl+tap, and its list for downloading a far file. Taps on the toolbar, the bar or a border leave it held. (c532)
- The command palette offers what an action's argument can be. Type `:profile ` and the profiles are listed, the one in use marked; the same for `toolbar`, `session`, the workspace actions (with each workspace's name), `load_layout`, `mode`, `module_click`, `attach`, and the fixed words of every other action (`focus next`, `latch ctrl`, `bar toggle`). They narrow as you type; Enter runs one, Tab puts it in the line. (c546)
- Shell commands from the command palette: `leader :`, then `!make test`, as in vim. The command runs in a float in the focused pane's directory, and the float stays when it ends so you can read what it printed: `q` closes it, Enter runs it again. `:!` alone opens a shell there. (c585)
- On Android, `download_here` no longer tries to open the Downloads folder, which Termux's opener ignores: it announces the file with `termux-media-scan` (Files' recent list, the gallery), and the toast says where it is. (c532)
- A ranma inside another sends its toasts to the one around it, which shows them in its own stack. They used to be drawn in the same corner as the outer's, on top of them, and were never seen while the inner's pane was not focused. A click on one runs the inner's `on_click`. Nested protocol 5; under an older outer, the inner draws its own as before.

### Changed

- The toasts after an upgrade or a `leader U` update name the version, not only a commit: `ranma upgraded to 0.7.0 (2fa31e9)`, and `0.7.0+5 (4e621ae)` for a build five commits past the 0.7.0 release. A packaged build shows its version and commit as before; one built without git, its version. (c521)

### Fixed

- A pane whose shell is still running a line it was given (`exec make && make test`, `:!make; make test`) no longer passes for one at its prompt. Saved layouts, snapshots and `reopen_pane` lost its command, and now keep the line. `close_workspace`, new in this release, asks before ending it. (c587)
- Attaching from a phone no longer ends the server and everything in it. A hook that reloaded the configuration (mobile.ranma switching to a profile, when one has a `setup`) left the hooks after it to run in a Lua that was gone.
- An image in a pane (fastfetch's logo, say) no longer fills a terminal that cannot draw it with boxes and stray characters, and no longer slows it down. ranma drew images' placeholder cells on every terminal attached; now only on those that show them, blank on the rest. It took two terminals on one server, one that shows images and one that does not, as when a pane on a kitty desk runs `ssh work` and you ssh back from work. (c560)
- The log says why a terminal left a server (detached, switched, taken over, closed, or dropped because it took no output), and what the detection of a server shown inside itself went by, each terminal named by a short mark that is the same in both machines' logs. A terminal any write failed on is now dropped at once; some writes ignored the failure and went on sending into a stream cut mid-frame. (c560)
- A server shown inside itself through another machine (a pane runs `ssh work`, and the ranma there has a pane showing this server) no longer draws itself without end. ranma notices, freezes the terminal in the loop and asks which end goes: `l` closes the pane here, `r` or Esc disconnects the far side and keeps the pane. When the terminal typed in is itself inside the loop, it disconnects the far side without asking. Every ranma in the loop must have this version. (c559)
- `leader U` no longer starts a second update while one is running. Each server only knew its own, so a press in another terminal, or in one the upgrade had just restarted, wiped the running update's record and built again in the same checkout. Now it says `ranma is already updating (server 1 started it)`. (c529)
- When ranma cannot watch the config directory (inotify out of instances on a busy machine, say), the log says so, naming the directory and the reason, instead of the server running on without ever reloading an edit. The reload action still works. And when the kernel drops file events under load, ranma reloads rather than missing the edit. (c520)
- Changing any option in the settings panel no longer drops the theme keys of the profile in use until the next reload: a profile with `bar = { position = "bottom" }` over a theme with the bar on top had its bar jump to the top at the first edit, and `:profile` did not bring it back. A theme shown in `choose_theme` keeps them too.

## [0.7.0] - 2026-12-09

### Added

- Change what a plugin's bar module says: `ranma.module("net", { format =
  "{down} │ {up}" })`. A plugin's module declares the values it shows
  (`fields = { "down", "up" }`) and a default format, and returns the values
  from `render`; your `format` replaces the text, written before or after
  the plugin defines it, and a placeholder the module does not offer is an
  error at load that lists those it does (`ranma.has("module.fields")`).
  `ranma.module(name, opts)` with neither `render` nor `exec` now sets
  options (format, style, hover_style, priority, min_width, max_width) on a
  module defined elsewhere; a name nobody defines is an error.

- Place one plugin's badge where you want it on the title row:
  `ranma.titlebar { left = { "title", "badge:ports" }, right = { "badges" } }`.
  `badges` then holds the badges not placed by name. A plugin declares the
  owner it badges under with `ranma.badge_owner("ports")` while loading
  (`ranma.has("badge_owner")`); naming an owner nobody declared is an error
  at load that lists the ones declared. `rules`, `ranma.rule`'s badges, is
  always declared.

### Changed

- A server you quit on purpose (`leader Delete` then `y`, `quit now`, `ranma kill NAME`) is no longer offered back by the next server of its name. Its snapshot is set aside as `NAME.last.toml`, so the `restore` action there still brings it back after a quit by mistake. A shutdown, a signal or a closed terminal still keeps it and offers it as before. (c517)
- The warning about a role the theme lacks names the table to add, `` `[roles.lit]` ``, instead of `` `lit` ``, which read as a key missing from the theme's root. Under it, the toast now says what to do: the theme file to add it to, what a role holds (`fg`, `bg`, `styles`) and an example; the built-in theme, which has no file, gets a theme of your own that inherits it. `--check-config` and the log say the same. A toast's detail takes up to four rows instead of two, and on a screen too short for all of it the detail is cut to the room left (ending in `…`) rather than the whole toast being left out.

### Fixed

- `ranma --dump-types` declared a bar side as names only, so an editor flagged every group (`{ "cpu", "mem", style = "sys" }`, "Cannot assign `table` to `string`") and `center_min`. Groups, with their `style` and `priority`, and `center_min` are declared now.
- Text fields have a caret (card c487). A picker's query, prompts
  (`ranma.input`, renames), values typed in the settings panel, the settings
  and screen filters, a screen's `s:ask` line and copy mode's search were
  append-only: typing added at the end and Backspace took the last
  character, so a typo mid-URL meant retyping the rest. They now share one
  line editor: `←→`, `home` `end` and `ctrl+a` `ctrl+e`, words with
  `alt+b` `alt+f` or `ctrl+←→`, `backspace` and `delete` at the caret,
  `ctrl+w`, `alt+backspace`, `ctrl+u` (to the start) and `ctrl+k` (to the
  end), and a paste in at the caret. Wide characters take two cells, an
  accented letter or a joined emoji is one step, and a line longer than its
  field scrolls to keep the caret in view. Keys that already meant
  something keep it: a list picker's `home` `end` and `ctrl+k`, the
  settings filter's `←→` and `home` `end`, a screen filter's `home` `end`,
  and any key an `s:ask` names. A paste now reaches the settings filter, a
  screen's filter and `s:ask` line, and copy mode's search, which dropped
  it. See doc/CONFIG.md, "Typing a line".
- `label = "number"` on the workspaces module no longer empties
  `{program}`, `{icon}` and `{cwd}` in `border.title_format` (and the
  `[tabs]` formats and the `icon` piece). ranma stopped reading what runs in
  each pane when workspaces did not need it, though the border did: a
  `" {index}:{program}[ {cwd} {title} ]"` title read `1:`.
- A tooltip line longer than the tooltip (48 cells inside) wraps instead
  of being cut, so `ranma.tooltip` shows a long address whole. It breaks at
  spaces, breaks a word longer than a row where the row ends, and counts a
  wide character as two cells (one was drawn in a single cell before, and
  hid the character after it). The width cap stays. A tooltip too tall for
  either side of its anchor takes the roomier side and ends its last row in
  `…` A plugin that wrapped its lines itself can ask
  `ranma.has("tooltip.wrap")` and pass them whole.

## [0.6.0] - 2026-12-08

### Added

- Plugin screens that outlive a reload: `ranma.screen { id = "…", keep =
  true }` stays drawn while ranma reloads, keys waiting, and the plugin's new
  Lua takes it back by `id` where the user was (selection, scroll, typed
  filter, folds); unclaimed after two seconds it closes. `ranma.screen` with
  the id of an open screen adopts it in place. `ranma.screen_kept(id)` says
  whether one waits (`ranma.has("screen.keep")`).

- `ranma.hold_reload(name)` / `ranma.release_reload(name)`
  (`ranma.has("hold_reload")`): the reloads a file change sets off wait and
  come as one at the release; a hold lapses after 10 minutes.

- Screen headings with an `id` can be selected and take `keys`, `detail` and
  `group`; with `fold`, `enter` folds them, and the fold holds through new
  content. A filter opens every fold (`ranma.has("screen.fold")`).

- A screen's `rule` and `rule_keys` (a line of status and named keys in the
  rule above the keys) and `footer` (a sentence in the keys' place)
  (`ranma.has("screen.rule")`, `ranma.has("screen.footer")`).

- `ranma.download_here(path)` (`ranma.has("download_here")`): a file of the
  machine a ranma runs on, copied into the Downloads folder of the machine at
  the keyboard (over the same ssh `open_here` fetches through), which then
  opens that folder. Any file, up to 50 MB; a name already taken gets a
  number, never overwritten. The ranma around must be this release or newer
  (nested protocol 4).

- `export_settings` (`e` in the settings panel, or the palette): moves what
  the panel saved out of `settings.toml` into files you keep. `files` writes
  `lua/panel_settings.lua` (for `init.lua` to `require`) and a theme over
  yours for the theme keys, touching none of your files; `merge` writes the
  values into your `init.lua` and theme file in use, comments kept, after
  asking. Either way ranma loads the result without `settings.toml` and
  compares; a merge that does not match is put back, and only a match offers
  to clear `settings.toml`. Files are written through symlinks.
- `toasts.pause_on_hover` (on by default): while the pointer is on a toast,
  none goes; moved off, each has the time it had left.
- A `separator` bar module: a rule only where you list it
  (`right = { "net", "separator", "disk", "cpu" }`), any number of times and
  inside a group, in the separator's colour. It shows only between two
  modules that show, `bar.separator` is not drawn beside it, and its text is
  `ranma.module("separator", { text = " | " })` (`│` by default). The name
  is now built in: a module of your own called `separator` needs another
  name.

### Changed

- `open_here` and `download_here` from inside another ranma, when the ranma
  at the keyboard is too old, now name that machine ("the ranma on the
  machine you are typing at") and say to attach again after upgrading it,
  since its version is read when a terminal attaches. "The ranma around
  this one" read as the far machine.

- In a plugin screen's filter, `ctrl+u` clears the line, and `esc` clears a
  filter the user typed before it closes the screen (the edge says
  `esc clear`). A query the plugin opened the screen with is not cleared.

- The restore offer's `Enter` (and `y`) now restores and runs each pane's
  command; `w` restores with them waiting on their prompts, as `Enter` did.
  `r` still restores and runs.

### Fixed

- Copying in a terminal that ignores OSC 52 (GNOME Terminal, Ptyxis, Tilix,
  Terminator and the other VTE ones, an xterm not told to allow it) now
  reaches the clipboard. ranma said "copied" and the clipboard never
  changed. With the terminal on the same machine, every copy is now also
  set with `wl-copy` on Wayland, `xclip` (else `xsel`) on X11 or `pbcopy` on
  macOS (`system_clipboard`, on by default; not over ssh, and not under WSL,
  which has `windows_clipboard`). With none installed the terminal is still
  the only way, and `ranma health` now says where copies go. A selection is
  copied when the mouse is let go: the terminal's own Ctrl+Shift+C is not
  needed, and copies nothing, since the terminal has no selection of its own.
- `restore` brings a session back after a reboot. It never did: a shutdown
  hangs up the shells before the server ends, and the server, seeing its
  panes go, removed its own snapshot; a server told to end (`SIGTERM`,
  `SIGHUP`) died without writing; and the last snapshot a quitting server
  wrote had every pane's directory and command blanked. A pane that ends
  with nobody typing now leaves the snapshot as it was until someone types.
- The restore offer shows its keys (Enter, `w`, Esc) on its border. Any
  question whose keys were wider than its message was drawn without them.
- Restoring starts the new server's first shell again in the first pane's
  directory, with its command. It kept its own, so a one-pane snapshot
  restored nothing.

- A theme that sets `outer_vertical` or `outer_horizontal` now means it on
  both sides of that axis, over an `outer_top`, `outer_bottom`, `outer_left`
  or `outer_right` the theme it inherits set. The same goes for a profile's
  theme and the settings panel's "Outer gap, ends" and "Outer gap, sides",
  which could show 0 while a side from the theme kept its gap (kanna over an
  older sumi kept a blank row above the bar).
- An upgrade in place (`ranma upgrade`, `leader U`, `install.sh`) keeps the
  profile in use, as documented. It went back to no profile, whether the
  profile came from a switch or from `ranma.set { profile = ... }`.
- A style naming a role the theme in use lacks (`style = "where"` under a
  theme with no `[roles.where]`) is drawn as `normal`, with one warning per
  load naming the theme, the roles and who uses them. It refused the whole
  configuration, so choosing such a theme in `choose_theme` or the settings
  panel was reverted by a reload that kept the old one. The same goes for a
  title piece's style, a group's, a `{ text, style }` a module returns (drawn
  as `unknown style` in urgent) and a toast's `icon_style` (urgent).
  `choose_theme` says on a theme's row which roles it would draw as normal.
- The settings panel says when the profile in use sets an option (in its
  `set`, its `theme` keys or its setup's `ranma.set`): a `▲` mark, the
  profile's value in the source line, and a line saying a saved value won't
  take while that profile is in use. Such an edit is not previewed. It
  previewed and saved a value the profile put straight back, marked `◆`.
  `choose_theme` says so on `Enter` too.

## [0.5.0] - 2026-11-05

### Added

- `ranma.toast(text, { icon = "✓", icon_style = "ok", detail = "..." })`: a
  mark before a toast's text in a style of its own (a theme role), and a
  second, dim line under it. `ranma.has("toast.icon")`, `"toast.detail"`.

- `ranma.set { profile = "main" }`: the profile in use when ranma starts. A
  reload and an upgrade keep the one in use.

- `colors.module_dim`, `module_accent`, `module_urgent`: a module's styled
  text on its pill, as `module_fg` is its plain text, so a plugin's accent
  reads on a pill without changing `bar_accent` everywhere.

- `ranma.module("workspaces", { nested_format = "theme" })`: the workspaces
  of a ranma inside (` 1 [1:nvim 2:logs] `) in the theme's workspace formats
  instead, every level, dots and all, drawn as
  the formats are written (their own spacing), with a space only where two
  items would touch.

- `nested_bar = "inner"`: over ssh into a ranma, this ranma draws that one's
  own bar, its modules, groups, priorities and look (arrows, caps, roles),
  so each host's bar is set on that host. This ranma's workspaces (that
  one's in brackets), mode chip, bar position and `nested = "own"` modules
  are kept. `"outer"`, the default, is the bar as before.

- A log, `~/.local/state/ranma/ranma.log`: every error in full (a Lua
  error's traceback, a module's command failing, a plugin that did not
  load, a failed reload) and what each server did (started, upgraded,
  reloaded, terminals attaching and leaving). Written off ranma's own
  thread, repeats folded, rotated at 2 MB. A click on an error in the bar
  opens it in a float (`logs` action; `logs_open = "editor"` for your
  editor instead of `less`), and `ranma logs` prints its end.

- A profile can be another theme, `theme = { base = "latte", ... }`, and
  change anything `init.lua` can with `setup = function() ... end`, run
  last in a load made for it (binds, `ranma.set { theme = ... }`, plugin
  options, hooks). A switch to or from such a profile reloads the
  configuration, with a toast saying so; other switches are as before.
  `ranma.has("profile.theme_base")`, `ranma.has("profile.setup")`.
- `ranma.profiles()`: every declared profile, with whether it is in use,
  the file and line that declared it, and what it sets; and a
  `profile_change` hook (`profile`, `previous`) when another one comes into
  use, a reload dropping the one in use included. `ranma.has("profiles")`
  and `ranma.has("hook.profile_change")`.

- Bar modules give way by `priority` (`ranma.module("load", { priority = 20
  })`, and a bar group's `{ "cpu", "mem", priority = 30 }`): on a bar too
  narrow for everything, the lowest goes whole, on whichever side, before
  anything is cut. `max_width` (cells, or `"30%"` of the bar) cuts a
  module's text, a long title say, and `min_width` pads it so a changing
  reading does not shift its neighbours. Unset, a bar draws as before.

- An exec module's own `timeout` (`ranma.module(name, { exec = ..., timeout =
  20 })`), 5 seconds as before when it gives none.

- `[picker]` in a theme: `min_width`, `max_width` and `max_rows` of list
  pickers (44, 88 and 16 as before).

- `mouse_double_click`: the double-click (and double-tap) window, in
  milliseconds, 400 as before.

- `buffers_kept`: how many copies are kept to paste again (50 as before, up
  to 1000); `paste_buffer N` takes any N up to it.

- `toasts.position` (any corner, or the top or bottom middle) and
  `toasts.timeout` (the default seconds a toast stays).

- `mouse_wheel_lines`: how far one notch of the wheel scrolls (3 as before).

- Hints take `hint_alphabet` (labels for any layout), `hint_urls`, and
  `ranma.hint_pattern(regex, { action })`: paths, hashes or card ids labelled
  beside links, picked to copy, open, paste or call a function.
  `ranma.has("hint_pattern")`.

- `word_separators`: what ends a word for copy mode's word motions and a
  double click, alacritty's set by default.

- Copy mode's keys are binds: `ranma.bind(key, action, { mode = "copy" })` to
  the new `copy_*` actions (`copy_move`, `copy_page`, `copy_select`,
  `copy_yank`, `copy_search`, `copy_next`, `copy_prev`, `copy_exit`), the old
  keys being the defaults; `ranma.unbind` and `unbind_all` take `{ mode =
  "copy" }`.

- Workspaces drawn as anything: `bar.workspace_empty_format`,
  `workspace_urgent_format` and `workspace_activity_format`, hover colours
  (`colors.ws_hover_fg` / `_bg`), and `show = N`. Any module takes a
  `hover_style`. `message` is a module: listed on a side, messages show
  there instead of taking the centre.

- A powerline bar: `bar.join = "arrows"` makes a side's pills abut, with an
  arrow between two in their grounds; `[bar.left]`, `[bar.center]` and
  `[bar.right]` give a side its own caps, paddings, chip caps, join and
  arrow.

- Bar groups: a table in a `ranma.bar` side is one pill, its modules joined
  by `bar.group_separator` on the ground of the role it names. Any module,
  built-in ones too, takes a `style`: a role it stands on as a pill.
  `center_min` holds cells for the centre; a cut pill keeps its closing cap;
  `colors.separator` and `styles.separator` colour the separators.

- A bar module in a role with a `bg` is a pill of that ground: its caps (the
  role's own `left` / `right`, else the bar's) and padding are drawn in it,
  so each module can be a pill of its own colour.

- `splash.art`: art of the theme's own in the empty workspace's logo place,
  read as `background.art` is; `splash.keys = false` hides the keys under it.

- `panes.scrollbar_thumb` and `scrollbar_track` (characters) with
  `colors.scrollbar_thumb` and `scrollbar_track`: the scrollbar's looks.

- `border.overlay_style`: the frame of pickers, sheets, toasts, the settings
  panel and plugin screens, apart from the panes' `border.style`.

- `floating.shadow` (`shade` or `char`) and `colors.shadow`: floats and
  popups cast a shadow, a cell right of them and a row below.

- `panes.padding` (and a side's own, `padding_left` and so on): blank cells
  between a pane's edges and its text, in the pane's ground. With no right
  edge, the scrollbar sits in the right padding.

- `[icons]` in a theme: a glyph per program (by name, glob, or `"*"`), shown
  by `{icon}` in title, tab and workspace formats and by the `icon` title
  piece.

- `[tabs]` in a theme: a group's tabs by `format` and `current_format`
  (`{index}`, `{title}`, `{program}`, `{cwd}`), with a `separator`, caps
  (`chip_left`, `chip_right`) and `align` (`fill`, as before, or `left`,
  `center`, `right`), in the tab row and the `tabs` title piece alike.

- State colours: `colors.state_urgent`, `state_synced`, `state_zoomed` and
  `state_scrolled` (with `_fg`) colour a pane's edges and filled title row
  while it is in that state, in that order, after WM mode. The default theme
  sets `state_urgent`, so a pane that rang the bell while you were elsewhere
  now shows peach until you focus it.

- A `title` target for mouse binds: the title row but its buttons, heard
  before `border`, which hears it when no title bind does
  (`ranma.mouse("double@title", "toggle_floating")`).

- Pills on the title row: a table in a `ranma.titlebar` side is a group drawn
  as one pill on its role's ground, between the role's own caps (`[roles.x]`
  now takes `left`, `right`, `padding_left`, `padding_right`). With
  `border.title_ground = "pieces"` the row stays a line and the title is a
  pill on `title_bg_*` between the corners.

- A pane handle's `index`, `zoomed`, `synced` and `urgent`; a pane is urgent
  when it rings the bell or goes quiet while you are in another one, until
  you focus it. `ranma.has("pane.state")`.

- `ranma.titlebar` and `ranma.title_piece`: a pane's title row as pieces on
  three sides. Built in are `title`, `sync`, `badges`, `index` and `tabs` (a
  group's tabs, drawn in its row, which then has no tab row of its own); your
  own run per pane like state-driven modules, and one with an `action` is a
  button, with a `hover_style`. A narrow pane gives way by priority across
  the sides. A profile may carry a `titlebar`. `ranma.has("titlebar")`.

- A filled title row: `colors.title_bg_*` and `title_fg_*` (focused,
  unfocused, float) give the row the title is on a ground of its own, and
  `border.title_corner_left` / `_right` round it. `panes.floating_bg` gives
  an unfocused float its own ground. A pane may set all of these in its
  `style`.

- `border.edges` and `border.floating_edges`: which sides of a pane have a
  border, so a theme can draw a title row and nothing else. A pane gives a
  cell only to the sides drawn; a side left out is grabbed in the gap beside
  it. `[border.chars]` as a table gives sides their own characters (`top =
  "▛▀▜"`, `left = "▏"`) over any style; the six-character string still works.

- A theme colour can name another key in `[colors]`
  (`border_floating = "bar_accent"`) and takes its value, followed after
  inheritance, so a matugen template sets the base roles and the rest follow.

- Text in the settings panel and in plugin screens (a Kumiko card, the
  agents list) is selected with the mouse, as in a pane: drag, double click
  for a word, triple click for a line, copied on release. A click still picks
  the row. The `copy` hook hears it with `source = "slot"`.

- `ranma.toast`'s `on_click`: a function called when the toast is clicked,
  after it is dismissed, so a plugin's toast can take you to what it is
  about (agents.ranma jumps to the agent's pane). `ranma.has("toast.on_click")`.

- `pane:cursor()`: where the program's cursor is and the line it stands on,
  soft-wrapped rows joined, with the cursor's offset in characters and, at a
  shell prompt that sends OSC 133 `B`, what was typed (`input`, a right
  prompt and a grey suggestion left out). `pane:alt_screen()` and the `screen_change` event say
  when a full-screen program takes a pane, over ssh too. `ranma.mode`'s
  `cursor` (`block`, `bar`, `underline`) draws the focused pane's cursor in
  that shape while the mode is on. For a vi layer over a shell
  (vi.ranma). `ranma.has("pane.cursor")`, `"pane.alt_screen"`,
  `"hook.screen_change"`, `"mode.cursor"`.
- `ranma.open_here(path)` opens a file of this machine on the machine at the
  keyboard: from a ranma over ssh, the ranma around it fetches the file
  through the pane's own ssh and opens it with `xdg-open`, the way pasted
  files are uploaded the other way (CONFIG.md, "Opening a far file here").
  Only pictures, PDFs, audio and video, checked by name and content, and only
  just after a click or a key into that pane. openpath uses it for ctrl+click
  over ssh. `ranma.has("open_here")`. Nested protocol 3: both ranmas need this
  build, and an older outer is told about rather than sent the request.
- Android, in Termux: ranma builds from source there and runs natively, on
  the kernels Android tablets ship (4.14 included, which has no
  `pidfd_open`). The cpu module stays empty, since Android keeps
  `/proc/stat` from apps. The README's install section has the details.
- A release binary for Termux (`aarch64-linux-android`): `curl -fsSL
  https://masshirodev.github.io/ranma/install.sh | sh` in Termux installs it
  into `$PREFIX`, and `cargo binstall ranma` finds it too.
- Toolbar buttons follow the focus into a ranma inside: with the desk's
  ranma in a pane of the phone's own, `focus next`, `new_pane`, `leader` and
  the other pane and workspace actions act on the desk's (CONFIG.md,
  Toolbars, "A ranma inside"). `toolbar_target [follow|here|toggle]` pins
  them to this ranma or lets them follow; `ranma.has("action.toolbar_target")`
  tells a plugin it is there. Both ranmas need this build; an older inner
  leaves the buttons on the outer.

- `ranma.mode`'s `pass`: keys a mode leaves unbound go to the program
  (`true`), or only those with Ctrl, Alt or Super and those that type no
  character (`"modified"`), instead of being swallowed. `ranma.has("mode.pass")`.

### Changed

- `colors.title_fg_active`, `title_fg_inactive`, `title_fg_floating` also
  colour a title on the line (no `title_bg_*`), where they did nothing: a
  dark border can carry a title that reads. A border in WM mode, urgent or
  synced keeps its title in its own colour.

### Fixed

- A toast's ground (`toast_bg`) was under its border cells too, so it showed
  as a band around the box: half a row above the top line, half a column
  beside the right one. It fills inside the border only now, and the border
  stands on what is behind it, as a pane's does.

- Plain `kitten icat` drew nothing in a pane, for two reasons. Panes
  reported a size of zero pixels, and a program that places images asks for
  it first: they report the driving terminal's cell size now, as kitty does,
  and hear it again when a terminal with another one attaches. And icat
  sends its image with neither an id nor a number, which ranma passed on
  unplaced: such an image gets an id of ranma's own now, and is placed at
  the cursor like any other.

- A pill with no caps (arrows, or a side with none) kept no padding: its
  text ran into the arrows and its neighbours. Its blanks are kept now. With
  arrows they are in the colour the arrows are drawn in, the mode chip's
  for the mode, so no cell of another colour sits between them.

- With `nested_bar = "inner"`, whose value a module shows (the host's or
  the desk's) is the host's `nested` choice, not this ranma's: a host
  module on `follow` showed this ranma's own clock when that was `"own"`.

- `background.art` (and `splash.art`) take a name with its `.txt` too
  (`default.txt` is the `default` in the backgrounds folder); a path is the
  file as written. And an error in the settings panel, cut to one line
  there, is in the log whole, the panel saying `· ranma logs` when it is cut.

- A mistake in `init.lua` no longer keeps ranma from starting (a shell that
  starts it fell back to a plain one): it starts on the built-in defaults, an
  urgent toast says why until a fixed `init.lua` loads, and the error is in
  the log. `--check-config` still fails, so `install.sh` still refuses.

- A role's `fg` is optional (`[roles.sys]` with only a `bg` failed with
  "missing field `fg`"): unset, its text is plain text where it stands,
  `module_fg` on a pill. Nothing else in a theme was required, and a test
  now loads a theme of every section empty so nothing becomes so.

- Over ssh with `nested_bar = "inner"`: the workspaces of the ranma inside
  expand wherever its bar puts the workspaces (the centre too, not only the
  left); this ranma's own timed modules in that bar tick (the desk's clock
  was blank); and a module with no caps stands on `module_bg` (the centre's
  workspaces had no ground).

- With `join = "arrows"`, a module (the workspaces, any module with no role,
  and a role's module past its own text) stood on the terminal's background
  while the arrows round it were drawn in its ground: it stands on its
  ground now, as a pill with caps does.

- A bar cap or arrow with no ground to draw (no `module_bg` and the bar on
  the terminal's own background) was drawn in the terminal's text colour,
  light outlines round pills with no fill; it is blank now.

- A click on an error of a ranma inside another (over ssh), shown in the
  outer bar, did nothing: it now opens that ranma's own log, inside its
  pane. Both ranmas need this build.

- A theme key given to `ranma.bar` (or a profile's `bar`), such as `join =
  "arrows"`, now says it is the theme's and where it goes (`[bar]` in the
  theme, or a profile's `theme = { bar = { ... } }`) instead of only listing
  what `ranma.bar` takes.

- With an inner ranma's workspaces expanded in the bar (over ssh), modules
  now drop by `priority` as elsewhere, before the workspaces' names give
  way, and `join = "arrows"` draws one run across the whole side, the
  workspaces included; they were pills, and nothing was dropped.

- Every directory linked into the top of the config directory is watched
  behind its link, not only `themes/`, `lua/`, `plugin/` and `pack/`: a
  linked `profiles/` (profiles.ranma) or a folder `init.lua` reads reloads
  when a file in it is saved.

- A profile's theme keys are checked at the `ranma.profile` call, not only
  once the whole configuration has run: a bad one is an error there, which
  a `pcall` catches, instead of failing the load (at start, every terminal
  dropping to a plain shell).

- The settings panel drew `word_separators`' tab as it was, a control
  character on screen (a debug build panicked on it). Text values show
  their control characters escaped (`\t`), and are read back when typed
  over, so a value saved unchanged stays unchanged.

- An upgrade in place (`ranma update`, `install.sh`) wiped every pane's
  title a moment after restoring it, until its program set one again. A
  ranma inside one (over ssh) does that only when its title changes, so
  its workspaces vanished from the outer bar after every update of the
  outer. Broken by `word_separators` in this release; titles are kept now.

- A bar pill's plain text is in its role's `fg` (`[roles.sys] fg = ...`),
  the pill's text colour: it was drawn in `module_fg` or `bar_fg`, whatever
  the role said. Text a module styles itself keeps its own colour.

- The showcase example's `dir` title piece failed on every pane
  (`p.cwd` is a method, `p:cwd()`). The examples' title pieces are now run
  on a real pane in a test, not only loaded.

- A ranma inside another, over ssh, could vanish from the outer bar (its
  workspaces gone) and stay gone: the outer reads its reports only while
  the pane's title carries ranma's mark, and the inner sent that title only
  when it changed, so a title lost at the outer was never sent again. Every
  report now carries the title again.

- Resizing a float with the mouse moves the edges you grab. Its bottom-left
  corner dragged left used to grow the float to the right, since every resize
  moved the right and bottom edges; now the right edge stays put. The left
  border resizes too (it did nothing), and WM mode's right drag resizes from
  the corner nearest the pointer, as desktop window managers do.

- An update no longer fails for good after upstream's history is rewritten.
  `main` was rewritten on 2026-10-30, and every update clone made before then
  failed with "Not possible to fast-forward". `ranma update` and `leader U` now
  move ranma's own clone to upstream when a fast-forward cannot reach it,
  unless you changed files in it. **A ranma from before this release needs
  the clone reset once by hand:** `git -C ~/.local/share/ranma/repo fetch &&
  git -C ~/.local/share/ranma/repo reset --hard origin/main`, then update.

- Search finds anchored patterns. Copy mode's `/` and `?`, `pane:search` and
  `pane:watch` ran alacritty's search, which gave up on `^` past the first line
  it read and matched `$` only on a row the text filled: `^150$` found nothing
  in the scrollback. Each line (wrapped rows joined, the blanks after the text
  left out) is now matched on its own with the `regex` crate's syntax, the
  same syntax as before, so `^`, `$` and `\b` hold on every line, and case
  is still ignored unless the pattern has a capital letter.

- Under WSL, copies sometimes never reached Windows' clipboard though ranma
  had made them (the status said `copied`, `choose_buffer` listed them): the
  OSC 52 they leave as can be lost in ConPTY, between `wsl.exe` and the
  terminal, or by a clipboard another program holds open. A WSL ranma now
  also sets Windows' clipboard itself with `powershell.exe`, retrying while
  it is busy, for every copy made from a terminal on that machine (not one
  attached over ssh). `windows_clipboard = false` turns it off.
- On WSL, a server whose terminal window had closed could no longer start
  Windows programs: `paste_image` failed with `UtilAcceptVsock: accept4
  failed 110` after ten seconds, and so did nvim's clipboard, `code` and
  any `.exe` in its panes. Programs the server starts now go through the
  WSL session of an open window: the one you attached from, else the
  newest. A client sends its `WSL_INTEROP` when it attaches. Panes opened
  before the upgrade keep the old value (CONFIG.md, "On WSL, Windows
  programs need an open WSL window").
- Copy mode entered from a user mode (vi.ranma's `v`) left the user mode on
  underneath it, and it outlived copy mode: the bar said normal while the
  mode was still set, and a plugin was never told. Copy mode now leaves it,
  and `mode_change` says `copy` as it starts and `normal` as it ends.

## [0.4.0] - 2026-10-16

### Breaking

- The touch toolbar and the `mobile` profile left the built-in defaults for
  a plugin, [mobile.ranma](https://github.com/masshirodev/mobile.ranma),
  which also switches to the profile while a phone drives, so the
  `driver_change` hook you pasted for it can go. The default hako setup
  installs it. If your `init.lua` calls `require("hako").setup` itself, add
  `{ "masshirodev/mobile.ranma", install = true }` to its specs (or a file in
  `lua/plugins/`); with `plugin_manager = "none"`, clone it into
  `pack/plugins/start/`. Without one of those, a hook that switches to
  `"mobile"` finds no such profile. To not have it, `x` on its row in hako's
  screen (installed once, it does not come back), or `{
  "masshirodev/mobile.ranma", enabled = false }` in a spec file.

### Added

- `ranma dump-layout [NAME]`: prints the workspace it runs in, or a declared
  or saved layout, as the `ranma.layout(...)` call that declares it, to paste
  into `init.lua` instead of retyping a saved layout (CONFIG.md, "From a
  workspace to `init.lua`"). `ranma.LayoutNode` in `--dump-types` gains
  `scroll` and `width`.
- The `keyboard` action opens the phone's on-screen keyboard: Termux opens it
  for a tap only while nothing tracks the mouse, so it turns mouse reporting
  off for 1.5 s or until a key arrives. The touch toolbar's `⌨` button runs
  it, in the slot that was `send esc` (Termux's extra-keys row has Esc).
- `ranma.has("action.keyboard")`: the `keyboard` action, for a plugin that
  must also load into a ranma without it.
- `module_click <module>`: clicks a bar module by name, from a bind or a
  script, as a click on it does.
- The pointer moving over a menu or picker row selects it, as a desktop
  menu's hover does, in every picker; `choose_theme` previews the theme
  under the pointer. A pointer at rest moves nothing, so a row chosen with
  the arrows stays chosen.

### Changed

- `resize <dir>` moves the border the way the arrow points, as tmux's
  `resize-pane` and dragging with the mouse do. On the right-most and bottom
  panes it ran backwards (`right` pulled the border left); panes with a
  neighbour after them, floating panes and strip columns behave as before.
- A profile in use that sets `layout` wins over a workspace's own
  (`workspace_layout`), so a workspace pinned to `master` at the desk is not
  three columns on a phone. The pin is kept and returns when the profile
  goes; `ranma.state().own_layout` is false while it is outranked.
- A click on a bar module that shows the value of a ranma inside the focused
  pane (followed, `nested = "follow"`) runs that ranma's `on_click`, so the
  docker and ports screens it opens are the far machine's. It is sent as
  one bracketed paste carrying a token from the inner's report, taken
  before anything open there, so nothing is typed into a modal. An `"own"`
  module, one the inner does not click, and an inner older than 0.4.0 keep
  this ranma's `on_click`. Update the inner ranma too.

### Fixed

- `install.sh` warns when another `ranma` comes before the one it installed
  in PATH (a release tarball in `~/.local/bin`). Servers started from that
  one re-exec it on every upgrade, so the new build never ran, while the
  install said they had moved to it.
- In a pane that holds a ranma (over ssh), Ctrl/Alt+click, hover and
  `@pane` mouse binds are the inner ranma's, as keys are. The outer's
  `click` hook took them, so openpath on the outer looked for the inner
  machine's path on its own and the click did nothing. Only the outer needs
  this build.
- In a user mode the focused pane's cursor is shown, so a mode that moves
  it (vi.lua's NORMAL, hjkl as arrows) is not moving it blind. Plain WM
  mode still hides it.
- In a user mode the outer leader opens WM mode, as the leader does. It was
  sent to the program instead, and the mode dropped, so clicking this
  ranma's workspace in an outer ranma's bar typed the workspace's digit
  into the program.

## [0.3.0] - 2026-10-13

### Added

- **macOS**, arm64 and Intel: release tarballs, the Homebrew formula and
  `install.sh`. What ranma asks of the OS (a pane's program, command line and
  directory, cpu and mem, an adopted child's exit) comes from libproc,
  sysctl, the host statistics and kqueue there. Configuration and state stay
  in `~/.config`, `~/.cache` and `~/.local`, links open with `open`, and
  `paste_image` reads the pasteboard through `osascript`. Tested in CI, not
  yet by hand on a Mac.
- `wm_mode.hint_at`: where the which-key hint stands, on the bar (as
  before) or in a corner or the centre; `ranma.mode` takes its own.
- `ranma.mode(name, { hint = ... })`: a user mode's own which-key pause;
  `false` keeps the hint out of that mode while WM mode keeps it.
- Renamed names keep working: an old setting, theme key, action, event or
  option is read as its new name, with a warning naming the file and line,
  and `--check-config` still passes (CONFIG.md, "Updating").
- `ranma.has(name)`: a plugin asks whether this build has a capability
  instead of comparing `ranma.version` (CONFIG.md, "Globals", lists them).
- Mouse binds: `ranma.mouse` on a pane's text, its border or the background,
  acting on what was clicked.
- Hooks: `layout_change`, `pane_resize`, `float_change`, `workspace_rename`,
  and `before_close`, whose handler can keep a pane open.
- Placement policies in Lua: `ranma.placement` returns a tree of splits, and
  `ranma layout-preview` draws it.
- A pane's own looks: a window rule's `style`, and `pane:style`, over the
  theme, kept through reloads and upgrades.
- Window rules match `program`, `cwd` and `host`, can set a pane's name and
  badge, and `group = NAME` tabs matched panes into one named group per
  workspace.
- Nested bar: a module the inner ranma also has is drawn from the inner's
  value while the inner is focused, and `ranma.module`'s `nested` option
  (`follow`, `own`, `hide`) chooses per module.
- Gradient borders: `colors.border_*_gradient` along `border.gradient_angle`,
  with a slider for the angle in the settings panel.
- Themes: `[roles.<name>]`, styles of the theme's own that bar modules ask
  for by name, and `[palette]`, the colours programs in panes draw with.
- `choose_theme` (`leader y t`): a picker that shows each theme as it is
  selected; Enter keeps it in `settings.toml`.
- The picker, redrawn: a tinted selection, a query row, columns and a footer
  of keys; menus as narrow as their entries.
- Page Up/Down and Home/End in pickers, plugin screens and the settings panel.
- A Homebrew tap, `brew install masshirodev/tap/ranma`.

### Changed

- In a user mode, a key the mode does not bind runs its global bind
  (alt+arrows, alt+digits, ...) and the mode stays; before, it was
  swallowed. Plain WM mode is unchanged.
- `leader U` updates in the background behind a toast with a spinner, which
  survives the server's own upgrade, instead of opening a floating pane.

### Fixed

- In a user mode the mouse works as it does outside WM mode: dragging in a
  pane selects, `mouse = "hover"` focuses, programs that use the mouse get
  their clicks, and right-click opens the pane menu. It was WM mode's mouse,
  which does none of those.
- In a user mode the which-key hint is titled with the mode's label, not
  the leader, and its keys are under the label rather than `yours`.
- A ranma inside another one shows its user mode's label in the outer bar
  (` ⧉ NORMAL `), not ` ⧉ WM `. Both sides need this build; an older outer
  still says WM.

## [0.2.4] - 2026-10-12

### Added

- Packages beyond Arch: `.deb` and `.rpm` for x86_64 and aarch64, signed apt
  and dnf repositories on GitHub Pages, `install.sh`, a Nix flake, and npm.
- aarch64 builds of every release.
- Round chips inside round modules: `bar.chip_left`, `bar.chip_right`,
  `bar.module_padding`, `bar.module_padding_left` and `_right`.

### Fixed

- A workspace at an unpadded module end gives its blank to the module's cap.

## [0.2.3] - 2026-10-12

### Added

- `ranma.module_shown`, `ranma.state().modules`, and the `module_shown` and
  `module_hidden` hooks: a module that fetches only while seen needs no
  interval to find out.

### Changed

- With no bar on screen, a bar message (`ranma.notify`, an action's word) is
  a toast instead of being lost.

### Fixed

- A resize re-renders modules that have no interval.

## [0.2.2] - 2026-10-11

### Added

- `hide_workspace` and `show_workspace`: a workspace kept out of the bar, the
  switcher and next/prev, still reachable by number.
- Profiles carry theme keys (bar position, borders, gaps), checked at load.
  `ranma.state()` has `profile`, `fullscreen`, `layout` and `own_layout`, and
  `fullscreen` takes on/off.
- Jobs get the server's `RANMA_SOCKET` and the focused pane as `RANMA_PANE`,
  so a plugin's popup is a `ranma.spawn` of `ranma popup`.
- Workspace names in `ranma.state()` and pane handles, and `ranma.layouts()`.
- `pane:watch` fires again for a row like one already seen, and afresh after
  `command_started`; `ranma.refresh_module` shows a module's new data at once.
- `command_started` carries the command line when the shell puts it in the
  mark.
- `ranma.client().focused` and the `client_focus` event.
- A `copy` hook: every copy ranma puts on the clipboard, with its text, its
  source and its pane.

### Fixed

- Two servers saving one plugin's store at once no longer collide on its
  temporary file.
- `exit_mode` from `ranma.action` leaves WM mode.
- `ranma.json.decode` reads `null` as `nil`.

## [0.2.1] - 2026-10-11

### Added

- `pane:marks()`: each command's prompt, command line, output and finish, from
  the shell's OSC 133 marks. They move with scrolling and reflow, and survive
  the shell drawing its prompt again (p10k's transient prompt, a resize).

## [0.2.0] - 2026-10-11

### Added

- Plugin screens: `s:push` takes `on_query` (a filter the plugin answers) and
  `on_back` (Esc pops a view), and keeps the screen's `on_close`.

### Fixed

- `s:set` clears a status, subtitle or count with `false`; `nil` leaves a
  field as it was, so a status could never go away before.

## [0.1.0] - 2026-10-11

The first release: a server holding sessions of tiled, floating and scratch
panes that outlive their terminal, with a client that holds nothing; Lua
configuration with binds, hooks, bar modules, plugins and hako, its package
manager; TOML themes; upgrading a running server in place; ranma inside ranma
over SSH; copy mode, hints, images, and the tmux shim. README.md is the tour
and doc/CONFIG.md the reference.

[Unreleased]: https://github.com/masshirodev/ranma/compare/v0.8.0...HEAD
[0.8.0]: https://github.com/masshirodev/ranma/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/masshirodev/ranma/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/masshirodev/ranma/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/masshirodev/ranma/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/masshirodev/ranma/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/masshirodev/ranma/compare/v0.2.4...v0.3.0
[0.2.4]: https://github.com/masshirodev/ranma/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/masshirodev/ranma/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/masshirodev/ranma/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/masshirodev/ranma/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/masshirodev/ranma/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/masshirodev/ranma/releases/tag/v0.1.0
