# Testing

Two layers, because the bugs live in two places.

## Unit tests — `cargo test`

Everything that can be pure is, and is tested without a terminal:

| Module | Covers |
| --- | --- |
| `keys` | chord parsing, strictness, round trips |
| `action` | dispatcher parsing, argument errors |
| `config` | defaults, user overrides, global binds, the bar and modules, the run-time API refusing at load, error messages carrying file and line; plugins: `require` finding `lua/` (`?.lua` and `?/init.lua`, the user's shadowing a package's), `plugin/` and `pack/*/start/*` sourced in order before `init.lua` (and `opt/` not), a failing plugin dropped with everything it bound while the rest load; `ranma.packadd` from `init.lua` in its order, a failing or hanging package file dropped on its own budget without failing `init.lua`, a second packadd and a start package skipped, refused at run time, a plugin that never returns stopped at load, and a callback stopped at its budget, under `pcall` and inside a coroutine too; timers made at load kept, and dropped with a failing plugin; `every` and `defer` ranges, `spawn` refused at load and its options strict; every config-building function refused from a bind instead of crashing; `user:<name>` events delivered in order there and then, a loop of emits stopped, emit refused at load, a bad name and a misspelt event named; the new events parsing, `pane_idle`'s range; the registry covering every `ranma.set` key and every theme key or naming why not, and every option existing in a default layer; a plugin's options declared, set from init.lua, read with `ranma.get` (at load its default), refused for a built-in name, a second declaration, an undeclared key or a wrong type; `settings.toml` winning over init.lua and the theme, an unknown plugin group kept with a warning, the layers per option, a write and read back unchanged, and its errors naming it |
| `theme` | inheritance, strict keys, colour forms, cycles, `dim_unfocused` range; an outer ranma's colours laid over key by key (a whole set round-trips, an unknown role, a missing one and a bad value cost nothing else, an unset role stays unset); a side's outer gap over its axis's |
| `layout` | dwindle and manual placement, removal (a leaving pane's share going to its twin, so a pane opened and closed gives the row back; a strip's column widths kept), geometry-based neighbours, Hyprland-style resize, swap, toggle split, groups (tab bars, new tabs, cycling, closing), exact tiling; an inset by each side's own amount |
| `input` | host key → chord, key/paste/focus/mouse encoding per pane mode |
| `render` | cell characters as drawn; colours resolved to RGB for dimming (the program's palette, then the host's, else unknown); a toast's bar, done in its edge colour, left dim, its count in the text's |
| `bar` | fitting three sides into a row (budget order, truncation, wide chars), exec modules (first line, timeout killing the whole process group), wall-clock alignment |
| `tmux` | the shim's global flags, tmux-style flag parsing (grouped, stuck values, unknown ones refused), `;` separators, targets resolved inside the caller's session, formats (`#{}`, aliases, conditionals, comparisons, unknown variables), key names |
| `ipc` | every request and query round-trips through its text form; malformed ones are refused with the reason |
| `hints` | URLs found in text without the punctuation around them, wrapped URLs as one link, OSC 8 links over text, labels (letters, then pairs, never one a prefix of another) |
| `osc` | OSC 133 C as a started command and C/D timed into a finished one (once, and not for a D alone); OSC 7 as a host and a decoded path (`file:///` with no host; other URLs and a path-less one ignored); sequences split across reads, OSC 9 and 777 notifications (not ConEmu progress), a nested ranma's hello, report and paste-image request, long and unrelated sequences passed without keeping state |
| `whichkey` | the hint's panel for the default binds at 80×24 (rounded and borderless), 120×35, 200×50 and the flowed 40×15, and their `x` and `y` folders opened, cell for cell against the handoff's own layout (`doc/handoffs/done/WHICH_KEY_MOCK.txt`, written by `WHICH_KEY_FOLDERS/fixtures.py`); every default group keeping its heading at 80×24; short key spellings; families, a family given a group of its own still folding, a rebound member on its own row, custom and Lua binds in "yours" |
| `nestbar` | the nested bar at 80 and 200 columns, one and two levels, focused-only and expand-all, and every step of the overflow ladder, cell for cell against the design handoff's own rendering (`doc/handoffs/done/NESTED_BAR_MOCK.txt`); an older or unknown report looks as today; urgency bubbling to a holder; a shown inner scratchpad's `S` coloured as current; a ranma in a scratchpad expanding `S` while shown (and with expand-all), counted while hidden, on the path one level in, clicked through holder 0, counted and urgent in the compact label, and a report without the field still parsing; "you are here" twice; clicks through a holder; the hello, its answer, and a report round-tripping through its OSC; the compact label on an unfocused pane's border at 100, 60 and 40 columns (urgent, WM, two sessions, two levels) and all 21 strips of its ladder, cell for cell against `doc/handoffs/done/UNFOCUSED_BAR_MOCK.txt`, its colours and clicks, and the no-border fallback; the hello answer a version-1 build still reads; the outer's colours ahead of its answer, found, leaving no input behind, and none or a non-object read as none; the pane strip taken from the innermost ranma with two panes, skipping one with a single pane, and a report without `panes` parsing; toasts round-tripping through their OSC (a bell inside one not ending it, a newer inner's fields read past); a toast's click needing the token and one number |
| `closed` | a closed pane's record newest first with its text file (trailing blank rows dropped, a header saying what it was); the oldest past 50 going with their text; `reopen_pane` walking back past reopened ones; no index read as empty, another format refused and then replaced on the next close; labels and details; in `app`: `close_pane` remembering a pane with its name and `reopen_pane` opening a shell with the name back, the list reopening the chosen one and `Ctrl+O` showing its text, a gone directory starting at home, no state directory and a gone text said so |
| `snapshot` | a pane's screen as text and back: history, colours, wide characters and wrapped rows cell for cell, the cursor; the shell kept behind a full-screen program, and its modes; palette changes |
| `app` (workspaces) | `swap_workspace` trading two workspaces whole (name included) and following, `last` going back, a free number moving it and the empty one left tidied, `next`/`prev` walking it along; `merge_workspace` moving tiles and floats with the focus kept on the pane focused; an empty workspace, onto itself, `empty`, and the scratchpad refused or ignored with a reason; `close_workspace` closing another workspace's panes, name and all without moving the view, the current one left empty and unnamed, a running program asked about by name and only `y` closing, a pane moved away while asked left alone, the last panes of ranma asked about at a prompt, a `before_close` hook keeping a pane and the workspace with it, `Ctrl+X` in the switcher, nothing to close and the scratchpad said so; all read and printed as written, `close_workspace empty` refused |
| `app` (snapshots) | a capture holding sessions, workspaces, floats and a strip; writes waiting for activity and only on change; the offer and its three answers; a session whose shells hang up while nobody types keeping its snapshot (not shrunk, not removed on ending empty) until someone types; a pane ended within seconds of a key shrinking it; keys, pastes, presses and the wheel counted as typing, resizes, focus reports, releases and motion not; a signal quitting through the loop; answering the offer starting the first shell again in its place's directory |
| `sysstat` | CPU usage from two /proc/stat samples, memory in use from /proc/meminfo, malformed input refused |
| `workspace` | taking panes out of the tree or the floating layer |
| `winch` | every SIGWINCH is a resize at the size then, the next one too; crossterm's own `Resize` is the event the input threads drop |
| `picker` | fuzzy scoring, filtering, selection bounds, creating a session by name, the rename prompt; `:!` as a shell line (in `app`: its float stays when the command ends, and focus goes back) |
| `update` | commits behind upstream and pulled but not installed, with and without fetching; a build the source has never seen behind nothing; the managed clone in the data directory unless `RANMA_SOURCE_DIR` names a ranma checkout (anything else refused); a directory in the clone's place that is not a checkout refused, not taken; the install command cloning only the managed source, and quoting; one background update at a time across servers (a live job refusing a second start from any server and keeping its record, a dead pid or an old claim not blocking) |
| `linesearch` | `^` and `$` holding on every line of the scrollback, not only the first one searched, and `$` at the end of the text rather than of the row; a line start not begun again after a match (`^a` in `aaa` once); smart case; a wrapped line matched as one, and two lines never run together; a wide character's match covering both its cells; empty matches left out; newest first stopping at the limit; the next match from a point, either way and round the ends; a bad pattern saying why |
| `panetext` | lines numbered from the screen's top into the scrollback and clamped; rows trimmed, wide characters one char; a regex search newest first through the scrollback, its limit keeping the newest, a bad pattern refused; the link under a cell found whole, from either half of a wrapped URL; a watch's matches on the screen alone, one per row, and only rows not matched before counted as new (a match that stays or scrolls up a row is not); a match on a wrapped row ending on the next line |
| `luapane` | a Lua pane handle's fields, `lines`, `range`, `search` and `cwd` on a real terminal; `ranma.pane()` defaulting to the focused pane, an unknown id `nil`, handles of one pane equal; pane methods queued in order with `ranma.action`; a handle outliving its pane refusing with "gone"; a bad pattern, option or key named; refused at load; `vars` shared by a pane's handles, its own per pane, and gone with the pane; `badge` queued and taken off, its owner, glyph, word and role checked; `watch` queued with its id and pattern, `unwatch` queued, a bad pattern refused; `ranma.open`'s options read into `ranma open`'s spec and queued in order with actions, each bad shape refused with its name |
| `devtools` | `ranma lua`'s display of values (numbers, quoted strings, lists in order, tables with sorted keys, depth cut with `{...}`, several returns one per line, statements returning nothing, errors); the LuaLS file describing every key of the real `ranma` table and every event, describing nothing that does not exist, and loading as Lua |
| `settings` | the settings panel cell for cell against the handoff's own rendering (`doc/handoffs/done/SETTINGS_PANEL_MOCK.txt`), fed the handoff's sample registry: ten 80×24 states (each row type selected, filtering, typing a colour, the question on close, peek, the keys card) in rounded and borderless styles, five 200×50 views with the group index and sources, and rows at list widths 69, 40, 34, 28 and 22; keys stepping, flipping, typing (a refused value saying why), resetting, undoing, cycling through unset, moving by group, filtering with the selection following, peek, the question on close and the keys card; saving keeping only what differs from the files |
| `screen` | plugin screens cell for cell against the handoff's rendering (`doc/handoffs/done/PLUGIN_PANEL_MOCK.txt`): agents, its keys card and peek, history, media and the dashboard at 80×24 in rounded and borderless styles, agents at 200×50 and nested at 40×15, every block at four list widths, badges after titles and their six-step ladder, tooltips mid-pane and pushed in from the bottom-right edge, a long line wrapped at spaces and a word too long for a row broken (roles kept, wide characters two cells and never split), a tall one going above near the bottom and cut with `…` when neither side holds it; the selection following ids through new content, tab by heading, the name filter, peek, `o`, row and screen keys, value steps, a plugin's own query, scrolling with nothing to select; the plugin manager's screen against `doc/handoffs/PLUGIN_MANAGER_MOCK.txt` (`screen_manager_tests.rs`): the list at 80×24, 200×50 and 40×15, keys card, peek, the sync's ask and its run with meters, first run, an ask's typed line, removing both ways, cleaning, the pushed log, in both border styles; hako's reworked screen against `doc/handoffs/HAKO_REWORK_MOCK.txt` (folded groups with their tags, the run on the rule, the reload's footer, `esc clear`), folds by enter and by tab, held through new content and opened by a filter, a heading's own keys, a kept screen waiting then taken over in place; an ask taking only its keys and esc, its line typed into, paired keys as two keys, esc popping a push with its selection, `o` on a row's group; in `app`: the slot (settings or a screen) handing the keyboard to the panes on a click, a focus move or `leader p` and taking it back on a click or `leader p`, `q` closing a screen unless the plugin binds it |
| `app::themes` | the theme picker listing the built-in and the config directory's themes, the one in use marked, one that does not load saying why; moving onto a theme showing it and closing putting the old one back with nothing written; choosing one writing `theme` to `settings.toml` beside what the file held (and making a config directory not made yet), applying it and telling `option_change` it was saved; a theme that does not load, a `settings.toml` that does not parse, and no config directory each said; a profile that sets the theme saying the choice waits; a theme lacking roles saying so on its row |
| `luaui` (tooltips) | `ranma.tooltip` queued with its anchor (the focused pane by default), its lines and roles and its keys line; `nil` taking it down; nothing to say, an unknown anchor field, more than three lines and an unknown role refused |
| `luascreen` | `ranma.screen`'s table read into blocks and callbacks (values in every shape, a log's `at` from 1, marks, details), `:set` and `:close` queued; strictness: a missing title, unknown fields, a long chip, a reserved key, a plugin filter without `on_query`, unknown blocks, rows without or with a repeated id, an unknown role, a key over an editable value, rows in a detail, an unknown log style, at load; meters, paired keys (`all`), a row's `group`, `:ask` (its answers' roles, `input`), `:push`, `:pop` and `select` read and queued, and each refused when malformed (a meter past 1, a reserved `all` key, a role outside an ask, an ask without keys or holding rows, an unknown push field, `esc` outside an ask); headings with `id`, `fold`, keys and detail, `keep`, `rule`, `rule_keys` and `footer`, `:set` clearing the rule and footer, `screen_kept`, and the refusals (a fold or keys without an id, enter on a fold, keep without an id, a malformed rule) |
| `config` (`ranma.json`) | JSON decoded into Lua tables and encoded back, a bad document named |
| `app` (`ranma.copy`) | text from Lua reaching the terminal as OSC 52 |
| `app` (WM mode) | an explicit `exit = false` keeping WM mode with `sticky = false`, an unset one ending it, and `exit = true` ending a sticky mode |
| `app` (plugin screens) | a screen opened from Lua with its chip on the bar, row and screen keys and value steps reaching the plugin, `:set` keeping the selection, `esc` calling `on_close` and `:close` not; `o` opening settings on the plugin's group alone and `esc` coming back to the screen; settings taking the slot and the screen hearing it; an ask's answer, its typed line, both keys of a pair and a pushed view's keys reaching the plugin, and esc back to the list's; a plugin's module with `on_click` clicked, one without it not clickable; a kept screen outliving a reload, keys waiting, taken back where the user was, closed when unclaimed, and an unkept one closing; held reloads waiting, coming as one at the release, lapsing after the cap, and a reload asked for going at once |
| `options` | dotted keys read, set and removed through tables (emptied tables going too); plugin options declared from a spec and checked strictly (name shape, required type and default, unknown fields and types, enum choices, ranges, colours); layers saying where a value comes from, a file repeating the default saying nothing, a colour's baseline being the theme |
| `store` | a store written by one Lua state read back by another, one copy per name, keys sorted, a removed key gone from the file; bad names, a function, a file that is not an object and a store past 1 MiB refused, the refused write leaving it as it was |
| `jobs` | a process's stdout, stderr and status; its lines, all of them in order, before its exit; batches holding the lines that arrived together, the next line after a batch went starting another, and the end sending what is held, with the test deciding when each line arrives rather than the clock; one that cannot start, and one past its timeout killed with its whole group; timers due in order, a one-shot gone, a repeating one not making up missed ticks, cancelling |
| `luaui` | `ranma.picker` and `ranma.input` options checked strictly (required callbacks and items, item shapes, unknown options, types), refused at load |
| `app` (Lua pickers) | a plugin's picker opened with its title and items, filtered by typing, Enter calling `on_select` with the item as given (extra fields kept) and the query, Esc calling `on_cancel`; a prompt starting with its text and submitting what was typed |
| `app` (Lua timers and jobs) | a deferred timer runs once, a cancelled one never; a failing `every` stopped and named; a spawned process's lines and exit reaching `on_line` and `on_exit` through the event loop |
| `app` (Lua toasts) | a click dismissing a toast and calling its `on_click`, one without it only dismissed; only the toasts still shown keeping theirs, a blank toast none; the pointer on one stopping their time, and moving off, a key, a resize or lost focus letting it run; `toasts.pause_on_hover = false` |
| `app` (paste holding) | an upload holding only what is typed into its pane: typing and Esc in another pane going there at once, the path and what was held landing in the pane it was for with the focus elsewhere; the leader, a workspace switch in WM mode never held, Esc typed in the pane cancelling; two panes uploading at once, each with its own keys held |
| `app` (transfer toasts) | an upload's toast staying however long it runs, its bar following the meter five times a second and the ticks stopping once nothing runs, then rewritten in place to `uploaded to`; a failure said urgent in the same toast, or pushed anew when it was dismissed; a download's toast ending as where it went, an open's going |
| `app` (nested toasts) | an inner ranma drawing none under an outer of protocol 5 and sending them up, again only on a change (a moved bar is one) and afresh at a new attach; under an older outer drawing its own; the outer stacking them with its own, named after the inner's host, moving a bar in place, not bringing back one dismissed for a bar but for new text, letting go of one the inner dropped and of all of them when the pane closes, passing a click down with the inner's token; toasts from a pane with no ranma ignored; a passed-down click clicking the inner's toast, and one with the wrong token not |
| `app` (loops) | a terminal's mark found in the pane whose ranma carries it, until that ranma ends, a list replaced whole and a malformed one ignored; each terminal told its own mark and the panes' once each, a closed pane's dropped; a standalone ranma passing them on only under an outer and only on a change; a terminal shown in its server's own pane held and sent nothing while the question is up, `r` sending only that one away with the reason, `l` closing the pane and letting it go on, a `before_close` hook that keeps the pane leaving `r`; the question waiting for another picker, going with the loop, dropping its first keys and ignoring others; no question when the terminal typed in is in the loop |
| `app::copy` | base64 for OSC 52 |
| `fetch` | only picture, document and media names opened, and their first bytes matching the name; the far command quoting the path and refusing control characters, and, run by a real `sh`, printing the size before the file; a whole download through a stand-in ssh, its size line read off, its bytes counted against it, and a missing file's error; a download taking any file but a folder, an open refusing the same script; Downloads never overwritten (numbered as browsers number, `a (2).pdf`), the same bytes again being the copy already there, a missing folder made |
| `app` (open and download here) | an inner ranma asking the outer to open or download, or saying the outer is too old for each; nothing tried across a bare ssh; a request heard only from a ranma pane clicked into in the last 35 seconds; the outermost doing it itself and saying where a download went, a middle one passing a download on up as a download; a failed fetch saying why and a stale answer dropped; a relative path refused by both calls |
| `app` (nested) | an inner ranma under an outer of protocol 1 overlays its bar while unfocused and reports in version 1; under protocol 2 it draws none; an answer it does not speak is no outer; the outer's colours taken only with `theme_colors = "outer"`, passed on as drawn, and dropped when a terminal without them attaches; the focused inner's taken only with `"inner"`, its theme's kept for an inner that sends none, dropped when focus leaves its pane, and passed outward at the report's top level only; `outer` in `ranma.client()` and `driver_change`; the report carrying the current workspace's panes as the strip names them; a followed module's click sent to the ranma inside as one bracketed paste with its token, the outer's own `on_click` for `"own"`, an inner that does not click it, or one with no token; on the inner's side the paste clicking the module over an open palette without typing into it, and a paste with the wrong token pasted as text |
| `pty` | a redraw after an upgrade is a row-short resize and back, and a resize made meanwhile is not undone |
| `man` | Markdown into roff: code, strong and emphasis as fonts, a code span across a line break, links as their text, headings as sections, lists, fences, tables as tagged paragraphs; no line starting a request; the keys page listing the folders, the keys outside WM mode and the strip's; the config page carrying every `##` section of `CONFIG.md` |
| `main` (man pages) | `doc/man/` equal to what `--dump-man` writes now, and nothing in it that is not generated any more; every argument the CLI shows having help text |
| `wslinterop` | the sockets in `/run/WSL` that count as live sessions (not the boot ones, not a dead relay's, not a link or another file); the attached terminal's socket first, then the server's own, then the newest; a closed window's passed over; none with no window open; WSL's own complaint recognised |
| `winclip` | copies reach Windows' clipboard only from a local terminal under WSL with the setting on; a burst of copies gives way to the newest; a failed write is said and the next still goes; the text goes in as UTF-8 bytes and leaves no file; the PowerShell argv runs single-threaded and retries a busy clipboard. Not covered: PowerShell itself, which needs Windows |
| `paste` | which pastes are nothing but paths of files that exist (one or several; quoted, escaped, `file://`, a plain path with spaces, Windows under WSL) and which are text; a `text/uri-list` read for its local files; names made inert and paths quoted as words; the upload's ssh argv (its remote command dropped, `-t`/`-N`/`-f` taken out, glued values kept, `--`); the clipboard command per platform; `paste.image_command` naming files (a `files` line, absolute paths only, none refused) and the path of the file it named typed with its own name, its failure said as its own; a whole upload of two files through a stand-in ssh that runs the far side's real shell in a temporary directory of the test's own (the shared one is every test process's), both files' bytes counted against both files' sizes, and a folder refused; a size line read off the front (a BSD `wc`'s padding too, an unfinished or overlong one not); a metered command counting what it prints and what it reads |

Seconds to run. Run them on every change.

**When a man-page test fails**, the CLI, `doc/CONFIG.md` or the default binds
changed and `doc/man/` did not: regenerate it and commit the result.

```sh
rm -r doc/man && cargo run -- --dump-man doc/man
```

**When a which-key fixture test fails** after a change to the default binds,
update the rows in `doc/handoffs/done/WHICH_KEY_FOLDERS/wk.py` to what the hint
should now show, then run `python3 fixtures.py` in that directory. The Rust
hint must then match the redrawn panels; a group past nine rows will not fit
at 80×24.

## Coverage — `cargo llvm-cov`

**The floor is 86%** for lines and functions, held by `.githooks/pre-push`
and CI with `cargo llvm-cov --workspace --fail-under-lines 86
--fail-under-functions 86`, and recorded as `floor` in `.hajime.json`, whose
check fails any commit that lowers it. A change that lowers coverage adds
tests in the same commit; the floor is not lowered to make a push pass. It
rises with the code: once both figures clear the next whole number by about
0.3 points (functions move by a few hundredths between runs, on paths that
depend on timing, and a floor at the edge fails pushes at random), raise it
everywhere it is written, together: `.hajime.json`, `.githooks/pre-push`,
`.github/workflows/ci.yml`, `AGENTS.md`, this section, `CONTRIBUTING.md` and
`README.md`.

It was set on 2026-10-28 at what the suite already held: lines 80.61%,
functions 80.19% (regions 79.70%). The thinnest modules then were `tmux.rs`
(lines 50%), `update.rs` (82%) and `toast.rs` (84%); the rest of the gap is
spread thin, much of it the terminal and server paths the smoke drives but
does not measure.

Raised since:

| Date       | Floor | Lines  | Functions | Regions | What brought it                  |
| ---------- | ----- | ------ | --------- | ------- | -------------------------------- |
| 2026-12-03 | 83%   | 83.82% | 83.49%    | 83.09%  | the tmux shim's commands, tested |
| 2026-12-03 | 84%   | 84.65% | 84.51%    | 83.94%  | the socket's queries on real panes, theme fallbacks, Lua pane reads |
| 2026-12-03 | 85%   | 85.44% | 85.47%    | 84.75%  | copy mode, link hints, window rules, config refusals |
| 2026-12-03 | 86%   | 86.37% | 86.61%    | 85.69%  | pickers, the render frame, settings, layouts, the Lua screen; test directories removed at exit |

The tmux shim shows the way to test code that talks to the server: its
commands reach ranma, the caller's environment and the log only through a
small trait (`Host` in `src/tmux.rs`), and the tests answer it from a table.
Code that needs a pane with a process behind it (queries, copy mode, hints,
rules on programs) opens real ones with `src/app/testing.rs`, which waits for
what the process prints rather than sleeping a fixed time.

A test that writes files takes its directory from `crate::scratch::dir(tag)`,
never from `std::env::temp_dir()` by hand: it gives a fresh
`$TMPDIR/ranma-<tag>-<pid>` and removes it when the test process exits. On a
box where `/tmp` is a tmpfs, a directory left behind is memory held until the
next reboot, and the hand-rolled helpers this replaced left about fifty a run.

An `App` never reaches the user's own files in a test. Two fields on it say
where it reads and writes: `layouts_dir` (`save_layout`, `load_layout`) and
`config_dir` (the themes the theme picker and the settings panel list, and the
`settings.toml` they and `export_settings` write). `App::new` fills both from
the real locations; the shared helpers (`src/app/testing.rs` and each module's
`app`) set them to `None`, and a test of what is written there points them at
a `scratch::dir` of its own (`src/app/themes.rs`'s tests, card c488). Code in
`app` that reads or writes either place goes through the field, never
`config::config_dir()` or `layouts::dir()` again, or a test would write to the
owner's config.

Branch coverage is not held, because stable Rust cannot measure it (`cargo
llvm-cov --branch` needs nightly). Regions are LLVM's own unit, not branches,
and are left off rather than stand in for them. Doctests are not measured on
stable either, so the hook and CI run them on their own after the suite.

```sh
cargo llvm-cov --summary-only        # the per-file table; about a minute
cargo llvm-cov --html                # target/llvm-cov/html, line by line
```

Its build lives in `target/llvm-cov-target`, beside the normal one, so it
does not throw away the incremental build `cargo test` uses. `cargo install
cargo-llvm-cov` (and `rustup component add llvm-tools-preview`) on a machine
without it, or the push fails at that step.

## Smoke test — `scripts/smoke.sh`

Builds the release binary and drives it inside a **private headless tmux server**
(its own socket, so it never touches your sessions), reading the screen back with
`capture-pane`. Everything it reads and writes is its own: an empty config
dir, private runtime, cache, state and data dirs (the data dir holds a stub
hako, so the default plugin manager loads without the network and without
yours), all removed when it ends. It checks what unit tests cannot see:

- panes and the bar draw, with the workspaces and clock modules; a split puts two
  panes side by side
- a float opened by `ranma open --float` and by `ranma.open` leaves the two
  tiles beside it at their sizes
- WM mode shows in the bar, and `Esc` and `Enter` both leave it
- a pause in WM mode shows the which-key hint with its footer, and `Esc`
  takes it away
- `Alt+Left` (a global bind) moves focus without the leader
- a search whose match is on the pane's bottom row puts its prompt on the
  top row, so the matched line stays in sight, and the prompt's row holds the
  query alone (none of the line it is drawn over)
- a click (raw SGR mouse bytes, as a terminal sends them) focuses the pane under it
- a click on the bar reaches no program: a mouse-reporting probe in the focused
  pane logs nothing for the hover, press and release
- typed input reaches the focused pane; tabs leave no stale cells
- two panes marked for synchronized input both get a typed line, and the bar
  says so; unmarked, the next line reaches only the focused one
- workspace 2 shows in the bar while current and disappears once left empty
- after a "reboot" (a snapshot planted for a server name), a fresh server of
  that name sets it aside and asks; Enter lays the panes out again, the new
  server's first shell taking the first place, with the saved command typed
  on the other's prompt and not run
- a shutdown's order: a server's shells hung up while nobody types, the
  server ending after them, leave its snapshot in place; a fresh server of
  that name asks with its keys shown on the border, and Enter brings both
  panes back, the first shell started again in the first pane's directory
- a saved layout loaded on an empty workspace opens its panes, types the saved
  command into the first, falls back to home for a directory that is gone,
  and `save_layout` writes the pane's directory back (the test's own
  `XDG_STATE_HOME`, never yours)
- a plugin dropped into `plugin/` while running loads on the reload, and hears
  a command start (OSC 133 C), a directory with its host (OSC 7, `%20`
  decoded), a title, a bell, the pane going quiet (`pane_idle` set to 0.5 by
  the plugin) and its own `user:` event emitted from a timer; `ranma health`
  lists it as loaded, `ranma lua` shows a table it evaluated in the server,
  and a Lua error there exits 1
- the settings panel opens from its action with ` SET ` on the bar; an option
  found by filtering and stepped is marked unsaved and counted, `w` writes it
  to `settings.toml`, and `Esc` closes the panel
- a plugin's screen opens from a global bind with its chip on the bar, a row
  key reaches the plugin, `Esc` closes it, and the pane under it keeps its size;
  a tooltip anchored with `pane:link_at` shows the whole link and goes on the
  next key; a badge shows on the focused pane's border after its title; a
  watch hears a prompt printed after it was set
- an empty workspace shows the splash (the logo, Enter, and the help key), and
  Enter and the keypad's Enter (tmux sends it as LF) there open a shell
- a broken config written while running is reported at once, and the old one kept
- a theme written while running is drawn: an ascii border, the title on the
  bottom edge from its format (with the program, read after a key), arrows on
  the focused pane; removed, the default border comes back
- help opens and filters by action
- `leader /` finds a string in the history, and `y` puts the match on the
  clipboard: the tmux server runs with `set-clipboard on`, so the OSC 52 write
  lands in its buffer and is read back with `show-buffer`
- a right click in a shell opens its menu at the pointer; Float floats the
  pane, and its menu then offers Tile
- a right click on a workspace in the bar goes there and opens its menu
  (Rename, not the pane entries)
- a link printed in a pane gets a label from `leader o`, and typing it puts
  the link on the clipboard
- ranma inside ranma: the outer bar shows the inner's workspaces in brackets,
  the inner draws no bar of its own, and the inner's WM mode shows after `⧉`;
  the outer's scratchpad opened over a fullscreen inner neither frames it nor
  makes it draw its bar; with a pane opened beside it, the inner's border
  carries the compact label and the inner still draws no bar, a click on the
  label's workspace focuses the inner, and closing the other pane takes the
  label away; a ranma started in the outer's scratchpad shows as ` S [1…] `
  and draws no bar, hidden it is counted (` S[1] `), and shown again it
  expands
- a new session shows in the bar; when its only shell exits, it ends and main is
  shown again
- `ranma open -P -d` opens a pane in the background and prints its id;
  `ranma capture` reads it, `ranma send` types into it, and `ranma wait` returns
  its exit status; `ranma panes` prints its table
- `ranma popup` opens a float, reads what is typed in it, and returns the
  command's output and exit status to the shell that asked
- `ranma tmux-shim` runs a script that drives tmux the way Claude Code's agent
  teams do: a placeholder pane split off in the background, named with
  `select-pane -T`, its process replaced with `respawn-pane -k` (running with
  its caller's environment and a `TMUX_PANE` of its own), then killed
- an OSC 9 from a pane shows a toast, and a command marked with OSC 133
  fires `command_finished` with its exit status and duration
- `ranma upgrade 1` moves the server to its build again in place: a toast, the
  same process, the screen kept, and a shell variable set before it still
  there after
- a new server starts in the profile `ranma.set { profile }` names, setup and
  all; an upgrade keeps it, and a switch to none holds across the next upgrade
- a full-screen program that redraws only when its size changes (as ssh
  passes resizes on) is drawn again after an upgrade, at its own size
- **idle CPU is zero** over five seconds (at most one 10 ms tick)
- a two-million-line flood finishes and leaves a clean screen
- the layout follows a host resize
- closing the last shell exits ranma with status 0

- a second terminal gets server 2 while server 1 is shown, and since the inner
  ranma above was a server 2 that quit with a pane open, this fresh one offers
  its snapshot back and `esc` declines it (the question takes every key while
  it is open: the first key typed into it is its answer); `leader d` detaches
  it, `ranma` reattaches with its screen intact, it survives its terminal being
  killed, and `ranma kill 2` ends it
- two terminals `ranma attach 2`: both show the screen, typing in either
  reaches it, the size follows the one last typed in, the smaller one, not
  driving, shows the screen cut off rather than wrapped and scrolled, the
  pointer moving over it does not take the screen,
  `leader d` in one leaves the other, and `attach --steal` sends the other away
- a resize that arrives in the same wakeup as input (the client stopped while
  both arrive, ten times): the bar is redrawn at the new width every time
- the mobile view on a shared server: a phone (`RANMA_MOBILE=1`, 52×34)
  joining changes nothing, typing on it brings the touch toolbar, typing at
  the desk takes it away (its own config dir, with the `driver_change` hook
  the defaults suggest). The click that takes the screen, which tmux cannot
  send, and the phone's screens against the handoff, row for row, are unit
  tests (`app::tests`: `the_phone_*`, `*_sheet_on_a_phone`, `landscape_*`;
  `chrome` and `toolbar` for the layout alone)
- an upgrade after a host resize comes back at the new size, bar on the last
  row

It uses an empty `RANMA_CONFIG_DIR`, so it tests the defaults, not your config,
and private `XDG_RUNTIME_DIR`/`XDG_CACHE_HOME`, so its servers can never meet
yours; it kills any it leaves on exit. Its panes start in `/`, not in the
checkout: their titles name their directory, and from a checkout as deep as
`~/projects/worktrees/<name>` the badge step had no room left on the border.
Minutes, not seconds: its steps wait for each frame rather than sleep a fixed
time (cards c454, c478), so a busy box makes it slower instead of failing it.
On 2026-12-08 it took 211 s with the workstation's load average near 30 on
12 threads; the "about 15 seconds" this said before the waits is no longer
true, and an idle box has not been timed since. Run it when a change touches
`app`, `pane`, `render` or `input`.

### Waiting, not sleeping

A step that does something and then reads the screen **waits for what it
expects**, with `wait_for` (a pattern on the screen) or `poll TRIES CHECK`
(any check: `shows bar ' WM '`, `hides screen 'smoke-tip'`, `buffer_is
needle-7`, `shows dscreen ...` for another session), read every quarter
second. A fixed `sleep` and one read is the smoke's usual flake: it passes on
an idle box and fails when the box is busy enough that the frame comes after
the sleep (cards c454 and c478, 2026-11-05 and 06). A server's socket
is there before its first pane is, so a step that needs a pane waits for the
pane (`first_pane`), not for the socket. A `sleep` stays only
where the check is that something does **not** happen (a restored command
not run, a click on the bar reaching no program), since there is nothing to
wait for there.

Two traps the helpers avoid, and a new step should too:

- **No `| grep -q` on a process's environment under `pipefail`.** grep
  quits at the first match, and the writer still writing the rest is killed
  by SIGPIPE, so the pipeline fails and the match reads as a miss. Against
  a live server with a 12 KB environment and every core busy, the old
  `server_pid` found nothing on 22 calls in 300, which is how the idle-CPU
  step found no server (c478). `ours`,
  `is_server` and `shows` read into a variable first and match that.
- **A process is found by what it is, not by elimination.** `server_pid
  NAME` takes the process whose arguments are `server --name NAME`, of this
  run's runtime dir, whose parent is not that server too (a child between
  fork and exec carries its parent's name, arguments and environment), and
  answers only when exactly one is left. It used to take the last of every
  ranma with ` server ` in its command.

A failure names the step that waited and what it waited for; the screen it
prints is the one at the moment it gave up. When the screen shows what the
step wanted, the step read too early: make it wait, do not lengthen a sleep.

## Against the last release — `scripts/compat.sh`

What an upgrade through a package manager does: a server and a config from the
last release meet this build (DESIGN.md, "What a release promises not to
break"). Nothing else tests it, because the smoke runs one build against
itself. It downloads the latest release's x86_64 tarball with `gh` (or takes a
binary as its argument), builds this tree (or takes `RANMA_NEW`), and checks,
each in a private headless tmux with private runtime, config, cache and data
dirs:

| Step | Passes when | A failure means |
| --- | --- | --- |
| config | the release's `--dump-config` and `--dump-theme` pass this build's `--check-config`; warnings are printed and allowed | a name was renamed without an entry in `src/renames.rs`, or removed (a Breaking entry, on purpose) |
| forward | a server the release started takes this build with `ranma upgrade`: same pid, a shell variable kept, `ranma ls` no longer saying "other build" | the handover's `VERSION` moved without a reader for the old one, or a field broke |
| old client | the release's client attaches to this build's server, draws, and its typing reaches the pane | a frame or `Hello` change an older client cannot read |
| back | the server goes back to the release's binary the same way, or, when the handover's format moved on, refuses with the server and its shell intact | a downgrade can lose a server |
| new client | this build's client attaches to the release's server and types into it | a frame or `Hello` change an older server cannot read |

The upgrades work as a package manager's do: the server runs a file at a
fixed path, the new binary is moved over it, and `ranma upgrade` is asked. The
build check is `ranma ls`, not the toast, because an earlier toast may still
be on screen. With no release yet it says so and passes. About 20 seconds after
the build.

Run it before a release, and after any change to `app/upgrade.rs`,
`proto.rs`, a name in the config, or the crossterm version (its event
serialisation is the `K_EVENT` frame). It was checked to fail on a handover
`VERSION` bumped with no reader for the old one.

The smoke is written to run on both. Where GNU and BSD tools differ it uses
the common form: `sed '$d'` for all but the last row (BSD `head` takes no
negative count), `sed -E` (BSD `sed` has no `\?`), one name to a `printenv`,
`mktemp` with no `--suffix`, and `ps` where there is no `/proc`. Its panes run
the `bash` on `PATH`, and a probe that sets the terminal raw puts it back.
Each of these once failed on macOS, or passed there without checking
anything.

## Git hooks — `.githooks/`

The gate above, run by git. There is no husky
here: this is a Cargo repo, and `core.hooksPath` does the same job without a
`package.json`. A clone does not carry git config, so arm each checkout once with
`scripts/hooks.sh` (`--check` says whether it is armed); worktrees share it.

| Hook | Runs | Skip flags |
| --- | --- | --- |
| `pre-commit` | `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `agent-docs-budget --check .` (when the dotfiles put it on `PATH`) | `SKIP_FORMAT` `SKIP_LINT` `SKIP_AGENT_DOCS` `SKIP_ALL` |
| `pre-push` | `scripts/hooks.sh --check`, the tests under `cargo llvm-cov` at the 80% floor, `cargo test --doc`, `scripts/smoke.sh`, `hajime check --offline` (when it is on `PATH`) | `SKIP_HOOKS` `SKIP_TESTS` `SKIP_SMOKE` `SKIP_HAJIME` `SKIP_ALL` |
| `commit-msg` | refuses `Co-Authored-By` trailers, `Claude-Session` references and emoji (Unicode's `Extended_Pictographic`, not the text symbols such as arrows) | `SKIP_COAUTHOR` `SKIP_EMOJI` `SKIP_ALL` |

`pre-push` first unsets the variables git gives a hook (`GIT_DIR`,
`GIT_INDEX_FILE` and the rest, `git rev-parse --local-env-vars`). Left set,
a test that runs git in a temporary directory, as the `update` tests do,
would act on this repository instead of its own.

`agent-docs-budget` keeps `AGENTS.md` and `CLAUDE.md` under the agents' read
limits (32 KB a file for Codex, 150 KB in total for Claude Code). It lives in the
dotfiles, so a machine without them skips the step rather than failing it.

The split is by cost: fmt and clippy are seconds on a warm `target/`, the
tests under coverage about a minute and the smoke a few minutes on a busy box, and
pushes are rarer than commits. The smoke runs on every
push rather than only for changes to `app`, `pane`, `render` or `input`, because
a hook cannot tell which a change touches. On a machine where CPU is scarce,
`SKIP_SMOKE` is the one to reach for.

## CI

`.github/workflows/ci.yml` runs on every push to `main` and every pull
request, on ubuntu-22.04: `cargo fmt --check`, clippy with `-D warnings`,
the tests under `cargo llvm-cov --locked` at the 80% floor and the doctests,
the smoke test (tmux installed from apt), and
`scripts/compat.sh` against the latest release. A `macos` job runs clippy, the
tests and the smoke on macos-15 (arm64) and macos-15-intel, with tmux and a
current bash from Homebrew (macOS's own bash is 3.2). It is the
hooks' gate for changes that did not come through these hooks: a
contributor's pull request, or a push with a skip flag. The release workflow
(`doc/RELEASING.md`) runs the tests again on the tagged commit, and its
`compat` job runs `scripts/compat.sh` with the binary it is about to publish
against the latest release, before anything is published.

## The website

The website is not in this repository: it is
[ranma-site](https://github.com/masshirodev/ranma-site), with its own checks.
It quotes `doc/examples/screenshot/` by line and pins the first line of each
excerpt, so an edit there that moves the quoted lines fails the site's build
(not this repository's). Run its build against your checkout before pushing
such an edit: `RANMA_DIR=$PWD yarn --cwd ../ranma-site run build`.

## Packages — `packaging/test/`

Every way of installing ranma, tried on the distros it is for, in Docker:

```sh
packaging/test/build.sh             # build and package in ubuntu:22.04, as release.yml does, into dist/
packaging/test/run.sh               # deb, rpm, script, repo and brew
packaging/test/run.sh nix           # the flake, built from source (minutes)
```

- `deb`: the `.deb` with apt on Ubuntu 22.04 and 24.04, Debian 12 and 13.
- `rpm`: the `.rpm` with dnf on Fedora and Rocky 9 (glibc 2.34, the floor),
  with zypper on openSUSE Tumbleweed.
- `script`: `packaging/install.sh` as root and as a user, run twice, then
  uninstalled; on Alpine it must refuse (musl); and against a config the
  new build rejects, the old binary must come back.
- `repo`: the apt and dnf repositories built by `packaging/repo/build.sh`
  with a throwaway key, served over HTTP, installed from as the README says.
- `brew`: the formula `packaging/brew/formula.sh` writes, pointed at the
  tarball in `dist/`, installed from a local tap in `homebrew/brew`, then its
  `test` block, `brew audit --strict`, and the man page. x86_64 only, as the
  image is.

Each install must run `--version` (naming where it came from),
`--check-config`, `--dump-config`, and a `--standalone` that lives three
seconds in a `script` PTY. The release workflow runs `deb rpm script brew` on an
x86_64 and an arm64 runner and `repo` on x86_64 before it publishes anything.
`build.sh` keeps its caches on `/mnt/hdd2/ranma-pkgtest` when that exists.

## On Android

No runner can start the Termux build (`aarch64-linux-android`), so release.yml
only builds and packages it, and a change to the Android half of `src/os/` or
to how it is built is checked on a device. On the workstation:

```sh
packaging/android.sh && packaging/package.sh aarch64-linux-android
```

then, in Termux on the device, `install.sh` from the tarball
(`RANMA_INSTALL_FROM=DIR sh install.sh --prefix DIR --no-upgrade`, so the
device's own ranma stays) and `scripts/smoke.sh` with that binary as
`target/release/ranma` and a `cargo` on `PATH` that does nothing. Copy over
`ssh host 'cat > file' < file`: Termux's sshd has no SFTP server, so `scp`
hangs. Last run 2026-10-20 on a Xiaomi Pad 5 (Termux, kernel 4.14): installed,
`--check-config` with hako and mobile.ranma, `smoke: ok`, idle 0 ticks.

## By hand

Not covered by any automated check: the `hover` event. tmux cannot send
pointer motion, so it is checked by hand: a `hover` hook toasting
`e.line .. ":" .. e.col` fires once per cell rested on, and not while the
pointer moves.

Milestone 3 was exercised by hand in the harness as well: the session switcher
creating a session by name, `(`/`)`, the pane switcher across three sessions, the
`session_switch` hook, a command rule floating `htop` at 50%, `v e w e y` copying
exactly "alpha beta", and a floated pane returning to its dragged position.

Milestone 2 was also exercised by hand in the same harness: floating (keyboard
move and resize), groups and `group_next`, the scratchpad (typing reaches it),
clicking a workspace in the bar, the wheel through scrollback and back to the
bottom on typing, the urgent style on a bell in a hidden workspace, a Lua bind
calling `ranma.action` that fires a hook whose `ranma.notify` shows in the bar, an
exec module with a format, and hot reload of that format.


The milestone 1 exit test was run by hand once in the same harness: `htop` and
`nvim` side by side, correct through a host resize from 160x40 to 110x24.
Anything visual that the smoke test cannot assert — colours, cursor shape, a
program's layout — still needs eyes: `cargo run --release` in your own terminal.
