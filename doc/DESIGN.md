# Design

ranma is a tiling window manager that lives inside a terminal: i3's container tree
and Hyprland's dwindle placement, where the windows are PTYs. It exists to be a
daily driver that is faster and less buggy than [tuios](https://github.com/Gaurav-Gosain/tuios),
and it gets there mostly by refusing scope, not by out-engineering anyone.

This document records the decisions and the reasons for them. When one changes,
change it here in the same commit.

## Why not tuios

tuios is the model for the *feel*. Its issue tracker (read 2026-09-28) is the model
for what to avoid, and its bugs cluster in four places:

| Cluster | Examples | ranma's answer |
| --- | --- | --- |
| Scope | agent inbox, mail overlay, remote hosts, worktree fan-out, web and SSH servers, multi-client tree sync | Not in scope. See [Non-goals](#non-goals). |
| Memory | 4 MB parser buffer per pane on both sides (#158), client holds every pane's scrollback (#157), RSS 2-3x heap (#160), queues bounded by slots not bytes (#159) | One process, one copy of each grid, byte-bounded queues. |
| Daemon/client desync | blank lines after reattach (#123), scrollback replaced not extended (#146), scrolled pane drifts (#143) | A server that owns everything and a client that holds nothing: nothing to desync. |
| Input guessing | IME text taken for a paste (#113), vim keys taken for a paste (#89), non-Latin layouts break binds (#202), mouse motion sent as keys (#78) | Pass bytes through raw outside WM mode; trust bracketed paste instead of guessing. |

## Decisions

### A daemon, and a client that holds nothing

**Changed 2026-09-28.** The first version had no daemon: sessions lived in the
one ranma process, and closing its terminal ended them. That was decided without
it being clear that it meant *closing the terminal kills every shell and job in
it* — which, it turned out, is a must-not. So ranma is a server now, and what runs
in a terminal is a client.

The reason for "no daemon" still stands, though, and shaped how this was done:
tuios's worst bugs (#123 blank lines after reattach, #143/#146 scrollback lost or
drifting) come from a client that keeps its own copy of the screen and has to
stay in step with the server's. So here **the server owns everything and the
client owns nothing**:

- The **server** is the whole window manager — panes, emulators, layout,
  sessions, Lua, rendering — unchanged, except that a frame's bytes go into a
  buffer sent to the attached client instead of to a terminal of its own. With no
  client it keeps running and skips drawing.
- The **client** is a pipe: raw mode and the alternate screen on its terminal,
  keys, mouse and resizes to the server (crossterm's events, as JSON frames),
  the server's bytes to the terminal. No screen, no scrollback, nothing to fall
  out of step. On attach the server starts its screen over at the client's size
  and draws everything.
- **Several servers, one per terminal.** `ranma` attaches to the most recently
  used server no terminal shows, and starts a new one only when every server is
  on screen. One shared server would have made a second terminal (a second
  monitor) take the first one's screen; this is the rule tuios was set up with on
  the PC. On a server reached over SSH, it is exactly "resume what the dropped
  connection left". `ranma attach NAME` names a server explicitly, and shares
  it with any terminal already showing it (see "Several terminals on one
  server"); `--steal` sends those away instead.
- **Detaching** is closing the terminal, losing the connection, or `detach`
  (`leader d`). **Quitting** (`leader Delete`, `ranma kill NAME`) ends the server
  and hangs up every shell in it, waiting for them, so their jobs go too.
- The server runs in a session of its own (setsid), so no terminal's hangup
  reaches it, and logs to `~/.cache/ranma/server-NAME.log`. Its sockets are
  `$XDG_RUNTIME_DIR/ranma/NAME.sock`, mode 0600, one per server, also carrying
  `ranma notify`/`action`/`open`.
- A server takes a new build without closing anything (see "Upgrading a server
  in place"); a newer client attaching to an older server says so. `--standalone` runs the old way, in one terminal only.
- **Moving between servers from inside** (`leader S`, the server switcher, or
  `attach NAME`): the server sends its client `Switch(NAME)` and lets it go; the
  client connects to NAME's socket and says hello again, keeping the terminal,
  its raw mode and the colours it asked at start. Dropping the old stream is
  what detaches it, so the server left behind is exactly as after `leader d`,
  and the server reached shares its screen with any terminal that had it, as
  `ranma attach` does. The server refuses the move, with the reason in the bar,
  for a client of an older build (it would not know the frame), for itself, and
  for the server the client runs inside, which the hello now names (`inside`,
  the client's `RANMA_SOCKET`) because only the client knows it. The client
  refuses that last one too, whatever a server says. `Ctrl+X` in the switcher
  kills a server after a question, as `quit` asks; this server is not killed
  from there, since `quit` already says what ending it closes. The server list
  is gathered on a thread: this server answers its own `status` from the very
  loop that asked.

Two things it forced: ratatui's resize and clear ask the backend for the
terminal's size, which a server does not have, so the server starts a fresh
ratatui terminal of the known size (and clears with the escape sequence) instead;
and a client attaching a server to itself (from inside one of its own panes) is
refused, as tmux refuses it.

### A server shown inside itself over ssh

**Decided 2026-12-21 (c559).** That last guard compares `RANMA_SOCKET`, which
ssh does not carry. A server whose pane runs `ssh work`, while the ranma on
`work` has a pane showing that same server over ssh, drew itself inside itself
without end: the screen could not be used, and the keys pressed at it were
acted on once the ssh ended. No one machine sees such a loop in what it
started, so the ranmas tell each other:

- **Every terminal attached to a server has a random mark** (`Client::mark`),
  kept across an upgrade.
- A server writes to each terminal that is inside a ranma the marks it is
  shown on and shows: that terminal's own, and every one its panes carry
  (`51377;terminals;<json list>`, whole, again only when it changes). So a mark
  travels outward through every ranma that shows it. A standalone ranma has no
  mark of its own and passes on its panes'. Each mark is listed once, so the
  lists settle in a loop too, where nested reports would grow.
- **A server that reads the mark of one of its own terminals out of one of its
  own panes is shown inside itself.** It **holds** that terminal: nothing more
  is drawn on it, which stops the loop at once and leaves a screen that can be
  read. Then it asks, on the terminal being typed in, which end goes: `l`
  closes the pane here (as `close_pane` does, so `reopen_pane` has it), `r` or
  Esc detaches the terminal at the far side, whose shell says why, and keeps
  the pane with its `ssh`. Closing the pane lets the held terminal go on, drawn
  whole. The question comes up on its own while someone types, so it drops the
  keys of its first 0.6 seconds, as `open_here`'s does, and other keys leave
  it standing. It waits for another picker to close.
- **With nobody to ask, it detaches the far side.** That is when the terminal
  being typed in is the one in the loop: a question drawn there could not be
  seen. It is the answer that closes no pane. A toast and the log say so.

It settles its own loop first and passes marks on after, so the server at the
other side does not cut its end as well. The one that acts is the one that
hears its mark first: with the way back open already, that is the server where
`ssh` was just typed, which is where the person is.

`r` ends the far terminal, not the far pane: that pane is another ranma's,
which goes back to the shell the terminal was started from. Closing it would
take a request from an inner ranma that closes an outer's panes.

The list goes to every terminal inside a ranma, not only the one driving, and
is not part of the report, which only the driving terminal's ranma is sent and
which holds only each workspace's focused pane. An outer that does not know
the word ignores it, so the nested protocol keeps its number. What it does not
catch: a loop through a ranma too old to pass marks on, or through one that
does not answer the question a ranma asks at attach (`nested = "off"`, or a
hidden bar with no ranma around it).

### Several terminals on one server

**Decided 2026-09-29.** A server had one client: `ranma attach` from a second
place took it, and the first terminal was sent away. Checking on the PC's
server from a tablet closed it on the PC. Now `ranma attach NAME` **shares**:

- **Every client is sent the same bytes.** The server still draws one screen,
  at one size, into one buffer; it only sends that buffer to each client. The
  clients still hold nothing, so this is not the "multi-client tree sync" the
  non-goals refuse (clients keeping copies of the layout in step): there is no
  copy to keep in step.
- **The screen takes the size of the terminal last typed in** (tmux's
  `window-size latest`). The clients are kept most recently active first, and
  the front one *drives*: its size, its colours, its title, whether it came
  over SSH, whether a ranma is around it. Only a key, a click or the wheel, or a
  paste moves the screen to a terminal. Not the pointer moving, not a resize, and not a focus report: every
  terminal answers the focus mode with one as it is re-enabled on each attach,
  which would hand the screen to whichever answered last. A terminal that
  joins does not drive, so a peek from a tablet leaves the PC's layout as it
  was. When the driver leaves, the next most recent one drives.
- A terminal that is not driving shows the screen at the driver's size: cut
  off if it is smaller, with room to spare if it is larger. It gets the whole
  screen again when it joins or resizes. Focus reports from it are dropped, so
  the programs inside see only the driver's focus.
- **Cut off takes autowrap off** (2026-09-30). The client turns it off while
  attached (`DECAWM`, `ESC [ ? 7 l`) and back on as it leaves. Until then,
  the smaller terminal wrapped every row too long for it onto the next and
  scrolled, leaving bars and borders stacked in the middle of the screen
  until something redrew it whole. A pane holding an SSH to a shared server
  showed this as soon as a split made it narrower than the terminal driving
  there. Off, a long row is cut at the edge; its last cell shows whatever the
  row ended with, and rows below the terminal's height land on its last row,
  which is where the bar is drawn last.
- **The pointer passing over is nobody there** (2026-10-01). Mouse capture
  turns on motion reporting, and every mouse event used to count as presence,
  so the pointer merely crossing a terminal took the screen. Found with a desk
  watched through VNC from work while working in a terminal SSHed home: moving
  the mouse across the VNC window flipped the screen to the desk's size, and
  the terminal being typed in got a cut-off screen; every resize it sent then
  (the outer ranma framing the pane as its scratchpad opened) was answered at
  the desk's size, leaving text from both sizes overlaid. Now only a press or
  the wheel takes the drive. From a terminal not driving, motion and drags are
  dropped (their positions are on a screen of another size); a release goes
  through, so a drag begun there before it lost the screen is not left held.
- **The click that takes the drive does nothing else** (2026-09-29, found
  planning the mobile view): its position was read off the screen at the old
  driver's size, and it arrived after the resize, landing on whatever was there
  then. The press is swallowed with its drag and release; keys and pastes have
  no position and go through (`Clients::arrive`).
- **`detach` and `attach NAME` act on the terminal whose keys asked for them**,
  not on every terminal showing the server. Asked for from elsewhere
  (`ranma action`, a hook), they act on the driver.
- **A terminal that stops reading is dropped.** Each client's socket has a
  one-second write timeout. Before, a stalled client only stalled its own view.
  Now it would freeze every other terminal on the server, for example a tablet
  asleep behind an SSH connection that is still open. The connection is shut
  down, not just forgotten, since its reader thread holds a clone.
- `ranma attach --steal NAME` keeps the old behaviour. Plain `ranma` is
  unchanged: it attaches only to a server no terminal shows, so a second
  monitor still gets its own.
- Upgrading hands over every client: the driver as before (`client`), the rest
  in `others`, defaulted so a handover from a one-client build still reads.

### A host's own bar, over ssh (2026-11-05)

With ranma over ssh in ranma, the outer's bar was drawn: its own layout
and look, with the inner's workspaces in brackets and a module showing the
inner's value where both had one by the same name. The owner wanted each
machine's bar its own: workspaces, title, agents and time at work, plus
ports on one host, plus docker but not ports or title on another, "and
these settings to stay inside the sshed machine and not inside the outer
one", but "not the host bar exactly, but mostly it, cause it needs to show
workspaces with inner workspaces and whatnot still". They also expected
`theme_colors = "inner"` to bring the host's arrows, which it does not
(colours only).

Two narrower fixes were filed first and set aside: per-module switches on
the outer (`nested` on any module, `nested = "inner"`), which leave every
host's bar to the outer's config and need a switch per module per host;
and `theme_bar` for the look alone, which moves the arrows but not the
modules. Both are what one move gives: **the inner sends its bar, and the
outer draws it** (`nested_bar = "inner"`, card c464).

- The report carries `bar` (`WireBar`): the sides as `ranma.bar` declared
  them, each module's fit and style, and the look as the merged theme's
  `[bar]` and `[roles]` tables. Tables, not a struct: the outer reads them
  with its own strict theme parser, so a key only a newer build knows
  leaves the outer's look rather than a look half understood.
- The outer lends it into its config while the focus is in that ranma
  (`follow_inner_bar`, as `follow_inner_colors` lends colours), and puts
  its own back when the focus leaves, before a theme or settings change,
  and drops it on a reload. Every reader of the bar (`bar_pieces`, the
  modules shown and ticked, the report this ranma sends outward, so a
  chain carries the innermost's) sees one config, rather than each asking
  whose bar is up.
- The outer keeps what is the outer's: the bar's position and size (the
  screen's, not the host's), its workspaces with the inner's in brackets
  in the place the host's bar gives `workspaces`, and the mode chip.
  Whose value a module shows was first the outer's `nested` marks; the
  owner's clock in the workstation's bar (follow, two spaces added) kept
  showing the work clock, the work ranma's own clock being `"own"`. The
  host decides that too now (card c472): its bar carries the modules it
  marks `"own"`, which show the desk's value (where the outer has such a
  module), and the rest show the host's.
- Off by default (`"outer"`): today's bar is unchanged until asked.
- A lent bar is the bar in use for everything a bar drives: its modules are
  scheduled when it comes and when it goes (a timed module ticks only while
  shown, so the desk's clock in a host's bar was never scheduled), and the
  nested workspaces expand on whichever side it puts them (card c468). The
  ladder that shortens their names still measures the sides but the
  centre, unless they are in it: a long title gives way before the names.

Two things the first use showed (card c465). The bracketed workspaces kept
their fixed `n:name` while the host's own theme drew dots, which is a
choice rather than a fault (names say which session is which), so it is
an option: `ranma.module("workspaces", { nested_format = "theme" })` draws
every level in the theme's workspace formats. And the host's round pills
came out as light outlines with nothing inside: its theme set caps and no
pill ground (`module_bg`), the bar's ground was the terminal's own
(`"default"`), and a cap is its ground drawn as a glyph, so it was drawn in
"default" as an ink, which is the terminal's text colour. There is no
colour to draw the terminal's background in, so such a cap or arrow is now
blank, as the ground it stands for is; a pill wants a ground to be one.

### A log of what happened (2026-11-05)

An error showed in the bar as its first line (`lua: runtime error:
...init.lua:35: attempt t…`, cut by the bar's width) and was gone with the
next message; a module's `render` that failed showed `name: error` and
nothing else; the traceback was dropped everywhere. Over ssh, after an
upgrade, or with a plugin that failed while nobody looked, there was
nothing to go back to. The owner asked for an error clicked in the bar to
open "a floating panel with it, or the logs in nvim", and was "down to
save logs of pretty much everything as long as it doesn't slow down the
app".

So there is one log, `$XDG_STATE_HOME/ranma/ranma.log`, every server in it
(one file to open, each line naming its server), written by `journal`:
errors in full (the Lua error with its traceback, a module's command
failing, a plugin not loading, a failed reload) and what servers did
(start, upgrade, reload and profile, terminals attaching, and leaving with why).
Not every key or frame: a log of everything is a log nobody reads, and
the rest of what happens is in `ranma health` and the hooks.

**It costs ranma's thread a channel send.** A thread of its own formats,
dedupes, writes and rotates, blocked on the channel in between, so the
idle smoke's zero wakeups hold. Writing from the event loop would have
put a disk write, or a stall on a slow disk, in the path of a key. Repeats
are folded there too: a module that fails every two seconds writes one
line a minute at most, with the count. Past 2 MB the file moves to
`ranma.log.1`: a size cap rather than a date, since a busy day and a quiet
week should both fit, and two files are what a pager opens without a
search. Before `journal::start` nothing is written, so tests and the CLI
never touch the user's log.

**Seeing it** is the `logs` action, which a click on an error in the bar
runs: a float with the log, in `less +G` or, with `logs_open = "editor"`,
`$VISUAL`/`$EDITOR` on its last line (`+`, which vi, vim, nvim and kakoune
take), since "in nvim" was the owner's own wish and a pager is the default
that works everywhere. A pane, not a screen of ranma's: search, copy and
the editor's own keys come with it. `ranma logs` prints the end of the
file, with no server needed, for the case it is most wanted in: ranma
itself misbehaving.

**An inner ranma's error is clicked through to it** (card c461). Over
ssh the error in the outer bar is usually the inner's, whose log is on
the other machine: the outer opening its own showed nothing of it, and
the first try at the feature did nothing at all on a click. So an inner's
report says when its message is an error's (`status_error`), and lists a
module showing an error among the modules that take a click. The outer
sends the inner the `logs` action for its message (`logs` is a forwarded
action), and the module's click for a module, and the inner opens its own
log in a float, inside the ssh pane. `Click::Module` now carries a
module's place among all of them, sorted, rather than among those with an
`on_click`: which modules take a click changes as errors come and go, and
a place in that list would move between a frame and the click on it.

### Upgrading a server in place

**Decided 2026-09-29.** A server kept the binary it started with,
so taking a new version meant ending it, and every shell with it. Now a
server **re-executes itself**: `execve` of the new binary into its own
process. Linux keeps the process id and every descriptor not marked
close-on-exec, and that is the whole trick:

- **The shells never notice.** The PTY masters are kept open across the exec,
  so no pane is hung up; and the process id is the same, so the shells are
  still its children and their exit statuses still come to it.
- **The terminal never notices.** The listening socket and the attached
  client's connection are kept too, so the client sees a redraw, not a
  disconnect. That works with clients of an older build, since the frames
  between them do not change.
- **State goes over in a handover file** (`$XDG_RUNTIME_DIR/ranma/`, 0600,
  versioned): sessions, workspaces, trees, floats, names, pane ids and
  children, and each pane's screen **as text**: its history and screen written
  out with their colours (wrapped rows kept wrapped), then its cursor, modes
  and palette, which the new process feeds to a fresh emulator. Not the
  emulator's own structures: those are large, and belong to a crate that may
  change between the two builds. The main screen behind a full-screen program
  is saved (alacritty's `swap_alt`); the program's own screen is not, and it
  is made to draw itself again. Shells come back with their scrollback as
  it was.
- **A redraw is a real resize** (2026-10-05). It was a bare SIGWINCH at the
  same size, which programs that compare sizes skip. OpenSSH is one: it sends
  a window change on only when the size differs, so a ranma or nvim across
  `ssh` never heard it, and its pane stayed blank until something redrew it
  cell by cell (a selection). Now the PTY is made a row shorter and put back
  150 ms later, unless the pane was resized in between. Each step is a real
  change that the kernel signals and ssh forwards. A ranma in a pane locally
  was never affected: it treats every SIGWINCH as a resize.
- **Output is held, not lost.** Before the state is written, every pane's
  reader stops reading (the scanner's reader reports "nothing yet"), so what
  a program prints meanwhile waits in the kernel's PTY buffer for the new
  process.
- **An adopted pane needs a PTY type of ranma's own**: alacritty's can only
  start a child, not take over a running one. It is a descriptor, a pid (a
  pidfd for its exit), resize and hangup, polled under the same two keys
  alacritty's event loop uses.

**It must not be able to lose anything**, since the alternative it replaces
is at worst a restart. So:

1. The new binary checks the handover first, in a process of its own
   (`--check-handover`): it reads and builds everything and adopts nothing. If
   it cannot, there is no exec, and a toast says why.
2. The old binary is copied aside (from `/proc/self/exe`, which still reads
   after `install.sh` replaced the file) before the exec. A new process that
   fails to restore anyway exec's that copy with the same handover.
3. Only a server does this. A `--standalone` ranma owns its terminal
   directly, and is simply restarted.

Found while building it:

- **The client's connection is read one frame at a time.** Frames are binary
  and length-prefixed, so a new process that started reading in the middle of
  one could never find its way back. The old reader used a buffer that read
  ahead; now, after the hello, each frame is read straight off the socket, so
  whatever the old process had not read at the exec is still there, whole.
- **Taking the state must leave the server intact**, since the dry run can
  still refuse: workspaces and sessions are copied, not moved, and a program
  on the alternate screen is put back there (blank) and asked to redraw if the
  upgrade does not happen.
- **Holding output** makes each pane's reader report "nothing yet" and waits
  50 ms for reads already under way to be parsed. A read that took bytes in
  that window and had not parsed them is the one way output could be lost; the
  window is the one read already in flight.
- **A new build started from a path**: `/proc/self/exe` names the file the
  server was started from until `install.sh` replaces it, then reads the old
  build. So the server remembers its path at start, exec's that path (the new
  build), and copies `/proc/self/exe` (the old one) aside first.
- Tried by hand with bash and nvim, twice in a row, and with a build that
  refuses the handover: same process, same shells (a variable set before is
  there after), scrollback and colours back exactly, nvim redrawn, an adopted
  shell's exit status reaching `ranma wait`, no descriptor left behind.

What an upgrade resets: the Lua state (the config runs again, as on a reload),
open pickers, pending toasts, WM mode. `ranma upgrade [NAME]` upgrades one
server, `--all` every one; `install.sh` runs `ranma upgrade --all` after a
good install, so installing a new build is enough. A server from before this
existed does not know the request, and says so: it needs one last restart.

**A pane's title is its terminal's too** (2026-11-05). The handover keeps
each pane's title, and the adopted pane's terminal must be told it as well,
not only the pane: alacritty's `set_options` announces the terminal's own
title, and a terminal rebuilt from a snapshot has none, so it announced a
reset. Once `word_separators` (c427) set the options of every adopted
pane, every upgrade wiped every title a moment after restoring it, until
each program set its own again. A shell's prompt does at once; a ranma
inside one only when its focused title changed, so the `⧉ ranma` an outer
reads was gone and the inner's workspaces vanished from the outer bar
after every update of the outer. `Pane::restore_title` sets both, and a
title event that repeats the title the pane has is a no-op, so it runs no
title rules a second time (which rules applied is not handed over).

### What a release promises not to break (2026-10-13, proposed)

ranma is released and packaged (v0.1.0 to v0.2.4), so an upgrade arrives
through a package manager, onto a running server and a config written for the
last version. Two of ranma's own choices make a break expensive. Strict
parsing turns a renamed name into an error, and a shell that starts ranma
falls back to a plain shell. And `ranma upgrade` makes the handover file a
contract between two builds. What each contract is, and what may change it:

| Contract | Who writes the other side | What guards it |
|---|---|---|
| `init.lua` names (settings, actions, events, bind and module options) | the user | the rename table, `--check-config` |
| theme keys, `settings.toml` | the user, matugen templates | the rename table |
| the Lua API plugins call | hako and the `*.ranma` repositories | `ranma.has` |
| the handover file (`app/upgrade.rs`) | the previous build | `VERSION`, CI against the last release |
| client/server frames (`proto.rs`) | a client or server one build apart | defaulted `Hello` fields, CI |
| the nested-bar OSC (`nestbar.rs`) | a ranma on another machine | its own protocol number (since 2026-10-03) |

**1. What a version number promises.** Before 1.0 the scheme is
`0.MINOR.PATCH`:

- A **patch** changes none of the user-facing contracts. A config, theme or
  plugin that worked on 0.2.4 works on 0.2.5 without a warning.
- A **minor** may rename, or (rarely) remove. A rename always comes with its
  old name mapped (point 2), so it is a warning and not a break. A removal is
  a **Breaking** entry in the CHANGELOG (point 5), which says what to write
  instead.
- The handover and the frames are **never** allowed to break between
  neighbouring releases, at any version. They are not public, but the person
  upgrading cannot opt out of them, and a broken handover costs every shell.

After 1.0 a removal needs a major. A rename with its old name still mapped is
not a break, and can happen in a minor.

**2. Renames: the old name is understood, not ignored.** One table
(`src/renames.rs`) lists `(kind, old, new, since)` for settings, actions,
events, bind and module options, and theme keys. Each parser looks a name up
there before it calls it unknown. A name found there is read as its new
name, and a warning names the file, the line, the old name and the new one,
with the same position an error would give (built 2026-10-13: a Lua call
names its file and line, a theme or `settings.toml` its file; an action
parsed from a string, with no Lua frame to ask, names only itself). `--check-config` prints the
warnings and still exits 0. A name in no table is an error, as today. This
is not the lenient fallback that AGENTS.md forbids: every name the parser
accepts is one it knows exactly. An old name stays in the table for at least
two minor releases (0.3 renames, 0.5 may drop it), and dropping it is a
Breaking entry. A *removed* name with no replacement goes in the table too,
as an error that says when it went and what to do instead, because
"unknown setting" is the least useful thing to tell someone who did not
change their file.

**3. The handover's `VERSION`.** A build reads the handover of its own
`VERSION`. `VERSION` bumps when an older reader would misread a newer
file: a field renamed, removed, or given a new type or meaning. It also bumps
when a newly added field is one whose loss an older build could not survive.
Adding a field with `#[serde(default)]` that an older build can drop
harmlessly (`looks`, `last_workspace`) does not bump it, and the handover's
structs never get `deny_unknown_fields`. When `VERSION` bumps, the new build
keeps a reader for the one before (read old, convert), so the forward path
(the last release handing over to this one) always works.

The backward path is narrower than it looks. A resume that fails re-execs the
old build with the file *the old build wrote*, so the fallback never sees a
newer file. A newer file reaches an older binary only on a **downgrade**
(`pacman -U` of an old package, then `ranma upgrade`). There, an older
`VERSION` refuses at `--check-handover`, nothing is exec'd, the server keeps
running on the newer build, and the toast says to restart. Within one
`VERSION` an older build reads a newer file and drops the fields it does not
know.

**4. Frames.** Every field added to `Hello` or `Status` is
`#[serde(default)]`, as they have been. A new frame kind is a break, because
both readers refuse a kind they do not know. So a server sends a new kind only
to a client whose `Hello` said it understands it (a defaulted field), and a
client sends nothing new to a server: what it has to add goes in `Hello`.
`K_EVENT` carries crossterm's own serialisation of an event, so **a crossterm
upgrade is a frame change**. CI catches it (an old client typing into a new
server), and the dependency bump is reviewed as one.

**5. Plugins ask what exists, not which version.** `ranma.has(name)` is
true for a capability this build has: `"module.nested"`, `"hook.before_close"`,
`"mouse"`, and so on. Comparing `ranma.version` is wrong twice over. A
`ranma-git` build reports the last tag but has everything since. And a
plugin cannot tell from a number which of several features landed in which
release. The list of names is one constant in the source and one table in
CONFIG.md, and a name once listed is never removed before 1.0. `ranma.version`
stays, for showing. A plugin that needs a feature writes
`if ranma.has and ranma.has("module.nested") then ... end`; `ranma.has`
itself is absent before the release that adds it, which is what the guard is
for.

**6. CHANGELOG.md** follows Keep a Changelog 1.1: `## [Unreleased]` at the top,
then `## [0.2.5] - 2026-10-14` per release, sections in the order
**Breaking**, Added, Changed, Deprecated (renames: old name, new name, when the
old one goes), Removed, Fixed. Breaking leads, and each Breaking entry says
what to change in your files. `release.yml` uses the tag's section as the
release notes, and refuses a tag whose version has none. Commit subjects
stay what they are: a log for whoever reads the history, not for someone
upgrading.

**What CI checks** (ROADMAP 14): against the latest release's binary, its
`--dump-config` and `--dump-theme` pass this build's `--check-config` (a
failure is a rename without an entry in the table, or a Breaking entry made on
purpose); a server it started hands over to this build and back; and each
build's client attaches to the other's server.

### The model: sessions, workspaces, a tree, a float layer

| Hyprland / i3 | ranma |
| --- | --- |
| monitor | **session** (a project: kumiko, wayfarer, ...) |
| workspaces 1-10 | workspaces inside a session |
| window | **pane**: a PTY and its terminal emulator |
| special workspace | **scratchpad**, a hidden floating layer per session |
| window rules | rules in `init.lua` (later) |

Each workspace holds:

- **A container tree**, i3's model. A container holds panes or other containers and
  has a layout: `splith`, `splitv`, `tabbed` (a *group*, in Hyprland's words), or
  `stacked`.
- **A placement policy** deciding where a new pane enters that tree. `dwindle`
  splits the focused pane along its longer side, the way Hyprland does; `manual`
  splits the way the last `toggle_split` said, the way i3 does. One data structure,
  both feels. `preserve_split` keeps a split's direction across resizes.
- **A floating layer** over the tree: panes with their own rectangle, moved and
  resized by mouse or key, drawn above the tiles.

**`master` is a third policy that owns the tree's shape** (2026-09-29, from
tuios's master-stack layout): the first pane alone on the left, the rest
stacked on the right, in tree order. It is kept by relayout, not by insert: a
tree already in the shape is left alone (so resizing the master or the stack
sticks), and one that is not, after a pane closes or moves in, a split is
toggled or a group made, is rebuilt from its panes. That keeps every other
operation ignorant of it, at the price that `toggle_split` and groups do not
survive in a master workspace. The tree remembers the master's share, so a
master that closes is replaced at the same width; `master_ratio` applies when
a master area forms, one pane becoming two.

**A pane leaving a split hands its share to its twin** (2026-10-18). A pane
that opens beside one in a row of the same direction takes half of that
one's share, so the rest of the row keeps its size. Closing it, floating it
or moving it away used to drop its share and spread the gap over the whole
row in proportion, so two even tiles, opened to 1 : ½ : ½, came back as
1 : ½ — two thirds and a third, for nothing done to them. Now the share goes
to the neighbour nearest its size, the one before it on a tie: the pane it was
split from has the same share unless one of the two was resized since, so
opening a pane and closing it is the identity. A guess, since the tree does not
record which pane a pane came from, and one that only goes wrong after a
resize, where a neighbour gets the space instead of the whole row. A strip's
top row is column widths, not shares, and is left as it is: a column closing
there does not widen its neighbour.

**Enter on an empty workspace opens a shell there** (2026-10-01). With no
pane, a key in normal mode reached nothing and was dropped; Enter is the key
you reach for in a blank terminal, so it now runs `new_pane`. The keypad's
Enter counts too: CR on most terminals (ranma never turns on the host's
application keypad mode, so it never arrives as `ESC O M`), LF on some, tmux
among them, read as Ctrl+J. Other keys on an empty workspace still do
nothing, and a global bind on Enter or Ctrl+J is checked first and wins.

**And the empty workspace says so** (2026-10-08). Enter opening a shell was
invisible: the screen was blank, as nvim's is without a dashboard. Now it
shows the logo (figlet's Merlin1, the one picked on patorjk's TAAG) and under
it the two keys that matter there: Enter, and whichever key is bound to
`help`, read from the binds so a remapped leader or help key shows as it is.
Drawn under everything, so a scratchpad over an empty workspace covers it,
and only in the state Enter acts in (nothing focused). It uses the bar's
colours (`bar_accent`, `bar_fg`, `bar_dim`) rather than theme keys of its
own: a new theme key is a strictness hazard for every user theme (see
AGENTS.md), and the bar's palette is already what the chrome speaks. It
shrinks to fit: the name in plain letters, then nothing. `splash = false`
turns it off.

Directional focus and movement work on **on-screen geometry, not tree order**. It is
the detail that makes it feel like a WM instead of a list of splits.

### Placement policies in Lua (2026-10-13)

`ranma.placement(name, fn)` declares a layout policy beside dwindle,
master-stack and the strip, chosen like them (`layout`,
`workspace_layout`). Decided:

- **It returns a tree of splits**, the same tree ranma keeps for every
  tiled workspace, not a rectangle per pane: directional focus, resize,
  equalize, saved layouts and snapshots then work unchanged. Helpers keep
  it readable: `h(0.6, a, v(b, c))` is "a on the left 60%, b over c on the
  right"; `ranma layout-preview NAME 80x24` draws the result as boxes with
  pane numbers, without opening a workspace.
- **It runs on structural change only**: a pane opening or closing, a move,
  the host resizing, the layout chosen. Never per frame, so Lua stays off
  the render path; under the 200 ms watchdog.
- **It gets** the panes in order, the focused one, the area in cells, and
  the workspace's own state table (kept between calls, for a master count or
  a ratio).
- **Resize and move keys are passed to it** as a message (`grow left`,
  `swap down`), as xmonad's sendMessage, and it returns a new tree; a
  policy that ignores a message does not resize.
- **Checked before use**: every pane exactly once, ratios 0.05-0.95. A bad
  tree or an error falls back to dwindle with a toast naming the node
  ("the second child of the tree: a split has two children or more"),
  never a blank workspace. New panes are placed as dwindle places them
  before the policy runs, so falling back is leaving the tree as it is.
- **A name is accepted once any `ranma.placement` in the process declared
  it**, so `workspace_layout centred` in a bind parses and a typo still does
  not. The configuration that sets `layout` to one must declare it (a load
  error otherwise); a workspace left on a name a reload removed falls back
  to dwindle with a toast. `Layout::Lua` holds a small interned id, so a
  layout stays a plain value, and is written by name in snapshots and the
  handover, the built-ins exactly as before.
- **The messages are the keys' action text**: the tiled `move`, `resize`,
  `equalize`, `swap_master` and `toggle_split`. A policy that returns `nil`
  ignores one.
- The settings panel's `layout` choice keeps to the built-ins for now; a
  placement is chosen in `init.lua`, with `workspace_layout`, or from the
  `y w` picker, which lists them.

### Layouts: tmux's presets, and saved ones

(2026-10-07.) The `layout` setting is a *policy*: it decides where each new
pane goes, every time. tmux users also expect the opposite kind of layout, a
*shape* applied once to what is already there, and a shape kept under a name
to bring back later. Both fit the tree without changing it.

**Presets are tmux's five, applied once.** `select_layout NAME` rebuilds the
current workspace's tiles, in tree order, into `even-horizontal` (side by
side), `even-vertical` (stacked), `main-vertical` (the first pane on the left,
the rest stacked on the right), `main-horizontal` (the first on top, the rest
side by side below) or `tiled` (a grid, as square as the count allows, the last
row sharing its width among fewer panes). The main pane takes `master_ratio`.
`next_layout` steps through them in tmux's order, tmux's `Space`; the
workspace remembers which one it showed last. Groups are flattened, floats and
focus are left alone, fullscreen ends. After that the tree is an ordinary tree:
the next pane opened is placed by the policy, resizing sticks. The one
exception is `layout = "master"`, which keeps its own shape by definition: a
preset other than `main-vertical` would be put back at once, so it is refused
with a message saying why rather than appearing to do nothing.

**A saved layout is a tree with each pane's directory and command.** Splits,
groups and shares are the tree's own; for each pane, the directory its shell
is in and, when something other than the shell is in the foreground, that
program's command line. The shell's name in the foreground is not enough to
call it idle (2026-12-31, c587): a shell given a line (`exec make && make
test`, `:!make; make test`) leads the foreground group while it runs it, so
its words are read too, and with `-c` or a script it is running that. The line
itself is what is kept, not `zsh -c '...'`. Floats are not saved: they are placed by hand, and a
rectangle saved at one terminal size is wrong at the next. Two sources, one
schema:

- `ranma.layout(name, def)` in `init.lua`, written by hand: a container is
  `{ split = "horizontal" | "vertical", group = bool, size = n, child, child,
  ... }`, a pane `{ cwd = "...", command = "...", size = n }`. `size` is a
  weight, like the tree's, not a fraction.
- `save_layout NAME` writes the current workspace to
  `$XDG_STATE_HOME/ranma/layouts/NAME.toml` (`~/.local/state`), the same
  schema with the children under `children`. It is state, not configuration:
  a file ranma writes does not belong in the directory the user edits and the
  config watcher reloads. A name `init.lua` declares is refused, so a saved
  file never shadows a declared one.
- `ranma dump-layout [NAME]` (2026-10-15) goes the other way: it prints the
  shown workspace, or a layout either source holds, as the `ranma.layout`
  call that declares it. A layout worth keeping is edited in Lua, where
  `--dump-types` gives completion and the strict checks name a typo, so the
  way from a workspace arranged by hand to `init.lua` should not be retyping
  a TOML file. It prints and never writes: where the call goes (`init.lua`,
  a module under `lua/`) is the user's file, and a dumped name that a file
  also saves is the same shadowing `save_layout` refuses, left for the user
  to resolve by deleting one. It asks the running server, since the
  workspace's tree and its panes' directories are only there.

`load_layout NAME` applies one to the current workspace. On an empty
workspace every pane is spawned: the shell in the saved directory (the home
directory when that is gone), and the command **typed into it**, as tmuxinator
does, rather than run in its place. A dev server that exits leaves its shell
and its scrollback, and the command is in the shell's history to run again.
On a workspace with panes, they fill the layout's panes in tree order and keep
their programs; panes the layout has beyond them are spawned, panes beyond the
layout are placed after it by the policy. Nothing is ever closed by loading.
Without a name, `load_layout` opens a picker of every layout, declared and
saved.

**A server keeps a snapshot of itself, and a fresh one offers the last**
(2026-10-07). A reboot ends a server without a clean exit, so saving on exit
alone would save nothing that matters. Instead a server writes
`$XDG_STATE_HOME/ranma/servers/NAME.toml` a few seconds after a key or a
change of layout, at most that often, only when it differs from the last
write, and once more as it ends (deleting it when it ends empty). Events
schedule the write, never the write itself, so an idle server stays at zero
wakeups.

**How a server ends decides what its snapshot keeps** (2026-12-03). Until
then the feature had never brought a session back, for three reasons found
together. A server killed by a signal died where it stood, with up to five
seconds of changes unwritten; now `SIGTERM`, `SIGHUP` and `SIGINT` quit it
through the event loop, which writes first. Its last write came after the
panes were closed, so every pane in it had lost its directory and command;
now it is written before. And a shutdown hangs up the shells, often before
the server hears anything: the server saw its panes end, ended empty, and
removed its own snapshot. A shell hung up cannot be told from one that
exited (zsh exits 1 on `SIGHUP`, as it can on `exit 1`), so the rule is
about the person instead: a pane that ends within three seconds of a key,
a paste or a click was closed by its user and shrinks the snapshot; one
that ends with nobody typing holds the snapshot as it was until someone
types again. The cost is that a program ending on its own while you are
away, followed by the server ending empty, is offered back once; the
alternative was a shutdown losing everything every time.

**A quit you asked for is not offered back** (2026-12-09, card c517, the
owner's call). Writing before the panes close was meant for a shutdown or a
signal, but it also kept a server quit with `leader Delete` then `y`, and
the next fresh server of that name asked to bring back what you had just
chosen to end. Now `quit` answered yes, `quit now` and `ranma kill` (which
sends `quit now`) write the snapshot as before and then move it to
`NAME.last.toml`, so no question comes, and the `restore` action of the
next server still brings it back: a quit by mistake costs one action, not
the layout. A signal, a shutdown or the terminal closing is not a quit
anyone asked for, and is offered back as before. The other choices were
keeping the offer (Esc each time you meant it) and a second choice on the
quit question (one more thing to read on every quit). It holds every session (name, accent, current workspace), every
workspace (name, the saved-layout tree, the focused pane, its floats as
fractions of the area, so they come back proportionate at any size) and the
scratchpad's floats.

A **fresh** server, one started rather than upgraded in place, moves its
name's snapshot aside to `NAME.last.toml` before writing its own, and offers
it: `Enter` restores and runs each pane's command, `w` restores with them
typed and waiting at their prompts, `Esc` declines. Nothing runs that was
not asked for, which is the surprise the first sketch of this guarded with
rules; one key says yes to all of it instead. `Enter` first left the
commands waiting, with `r` to run them; the owner moved running onto
`Enter` (2026-12-03), since saying yes to a session is saying yes to what
it was running, and a command left waiting is lost from the next snapshot. The `restore` action brings
`NAME.last.toml` back later, until the next fresh start replaces it. Names
line up after a reboot because servers are numbered from 1: the first
terminal opened gets server 1, and server 1's snapshot. Restoring fills
sessions and workspaces by name and number the way `load_layout` fills a
workspace, so the shell a new server opens first becomes one of the
restored panes instead of an extra. Answering the offer starts that shell
again in its place's directory with its command (2026-12-03): kept as it
was, it lost both, and a one-pane snapshot restored nothing. Only the
answer to the offer does this: the question takes every key while it is
open, so the shells there are unused, which the `restore` action later
cannot assume. `restore = "off"` neither writes nor
offers.

**The tmux shim still ignores `select-layout`.** A program driving tmux (an
agent team opening panes) reshaping the workspace you are working in is the
behaviour the shim exists to prevent; its log has one such call, ignored.

### Input: leader, then WM mode

Super belongs to Hyprland and never reaches a terminal program, and Alt collides
with shells and editors. So every WM action goes through a **leader chord**
(`ctrl+b` by default) that enters **WM mode**:

- Outside WM mode, every key goes to the focused pane. ranma only checks it for
  the leader; nothing else is interpreted. Keys are decoded from the host and
  **re-encoded for the modes the pane asked for**, the way tmux does it: a program
  in application-cursor mode expects `ESC O A` for Up even though the host, whose
  modes are ranma's, sent `ESC [ A`. Passing host bytes through untouched would be
  wrong for exactly those programs.
- Nothing is guessed. Pastes arrive as bracketed-paste events from the host and go
  to the pane bracketed only if it enabled bracketed paste; there is no "that
  looked like a paste" heuristic to misfire on IMEs or fast typing (tuios #89, #113).
- Inside WM mode, keys are looked up in the bind table. By default the mode is
  *sticky* — it stays until `Esc` — because WM actions come in runs (`→ → shift+→`).
  Actions that lead straight into typing (`new_pane`, `exec`, the switchers) end it.
- The leader pressed again inside WM mode sends the leader through, tmux style.

The default keymap mirrors a typical Hyprland keymap with Super removed: arrows
to focus, Shift+arrows to resize, `1`-`0` for workspaces, `w` to float, `g` to group, `s` for the scratchpad, `Backspace` for the session
switcher (where Hyprland's session menu is). hjkl is not bound by default because `j`
is `toggle_split` there.

**Digits: Alt, not Shift** (decided 2026-09-28). A terminal reports
Shift+1 as the symbol the layout puts on the key — `!` on US and ABNT2, something
else elsewhere — so `shift+<digit>` cannot be bound reliably. The kitty keyboard
protocol does carry the base key, but crossterm replaces it with the shifted one
when decoding, so enabling the protocol would not help without writing our own
input parser. `alt+<digit>` arrives as `ESC <digit>` on every terminal and layout,
so the defaults use it: `<digit>` goes to a workspace, `alt+<digit>` moves the pane
there and follows. The silent variant is left unbound, with the config showing how
to put it on `ctrl+<digit>` for terminals that report that.

**Synchronized input** (2026-09-29, from tuios's multifocus and tmux's
synchronize-panes; on `x a` and `x A` since 2026-10-09): `sync_toggle` marks panes, and typing into a marked pane
types into every marked pane of the workspace. It is marks, not a mode: one
unmarked pane in the same workspace stays a normal pane, so a scratch shell
can sit beside the synced ones. Each pane gets the keys encoded for its own
modes, as if typed at it; the mouse is not synchronized, since a click has a
place and the place is in one pane. The bar says ` ⇉ sync N ` in the urgent
style while any mark is on: input going somewhere you are not looking is the
one thing about this feature that must never be forgotten.

**The which-key hint** (2026-09-29; designed from
`doc/briefs/done/WHICH_KEY.md`, handoff in `doc/handoffs/done/`). A pause in WM mode
(`wm_mode.hint`, 0.5 s) opens a panel standing on the bar at its left end,
next to ` WM `, listing what the keys do. It never takes a key: any key puts
it away and does what it does, and the next pause brings it back after twice
the wait, so looking between deliberate presses does not make it flash. It
stays away while a picker, copy mode or link hints are up. Its rows come from
the real WM-mode binds (`whichkey::groups`): four directions of one action on
the arrows make one row (`shift+←↓↑→ resize`), ten workspaces on the digits
make `1-0`, prev/next pairs join (`ctrl+h/l`, `( )`, `ctrl+←→`); a member
rebound elsewhere stands on its own row. Actions the hint knows have a group
and a short name; anything else, and Lua binds (named by `{ desc = ... }`), go
in "yours", after workspaces. The layout (`whichkey::layout`) is the design's
own algorithm: at most half the screen high, the lowest height at which every
group fits across, trailing groups dropped whole and named in the frame if
none does, a flowed form without headings when even the first group does not
fit, nothing below 30×6. Tests hold it to the handoff's panels cell for cell.

Where it departs from the handoff, and why:

- Keys are spelled short (`M`, `alt+⏎`, `bksp`) in the hint only. The help
  palette still spells them long; the handoff hoped the two would agree, but
  the palette filters on what you type, and `shift+m` is what people type.
- One action on several keys is one row. The handoff shows only `esc leave
  WM` for the two keys that leave WM mode; the rule is `esc` when it is one of
  them, else the first key by spelling.
- The group of your own binds is named "yours", and a Lua bind with no `desc`
  is named "lua". The handoff asked for such a group without naming it.
- `? all keys` shows the key help is actually on, and the footer is left out
  when help is not bound at all.

What it does not do yet: a `desc` on a built-in bind is not used (only Lua
binds are named by it), and the panel is rebuilt from the bind table on each
frame it shows, which is cheap but not cached.

**Global binds.** A few keys are worth having without the leader — by default
`alt+arrows` to move focus, as asked for. `{ global = true }` puts a bind in a
second table looked up *outside* WM mode, before the program sees the key. The cost
is that the program never gets that key, which is why the defaults stop at four.

**The mouse is ranma's by default.** Click-to-focus needs the host to report the
mouse, and once it does, the host's own selection and wheel no longer reach the
panes. So capturing the mouse commits ranma to passing it on properly: clicks,
drags and motion to programs that enabled mouse reporting (encoded in the mode and
format they asked for, SGR or X10); the wheel as arrow keys to full-screen programs
without mouse support (xterm's alternate scroll); and the wheel through scrollback
everywhere else. A program gets only what a terminal of its own would: a press
in its text, the drags and the release that follow that press (even once the
pointer leaves it, as a real window keeps a drag), and motion while the pointer is
over it. A press ranma keeps, on the bar, a tab or a border, reaches no program at
all, release included; the release used to follow focus, clamped to the pane's
edge, and clicked whatever the program drew on the row nearest the bar.

**A right click opens a pane's menu** (2026-09-29, from tuios's
right_click_opens_menu, which the author had on). Where it opens was the
decision: never inside a program that asked for the mouse, since its right
clicks are its own (a file manager's context menu, say). So: on a border or
the title bar of any pane, and in the text of a pane whose program does not
use the mouse. WM mode keeps its right-drag resizing floats. The menu is the
one picker again, anchored at the pointer, whose entries are ordinary actions
on the pane it focused, shown with their keys, so the menu also teaches them.

A right click on a workspace in the bar opens that workspace's menu the same
way (2026-09-29): it goes to the workspace first, as the pane menu focuses its
pane, so its entries (new pane, rename, equalize, send to another session, all
workspaces) are the ordinary actions on the current workspace and none needs a
workspace argument. The scratchpad chip has no menu; any click toggles it.

**Hover selects** (2026-10-15). The pointer moving over a picker's row makes
it the selection, as GTK's and every desktop's menus do, rather than drawing a
second, hover-only highlight beside it: two marked rows in a list of ten is
one too many to read at a glance, and Enter then acts on what is under the
pointer, as a click would. It is every picker, not only the menus, since they
are one widget and a palette that ignores the pointer while its menus follow
it would feel broken. Motion alone moves it: a terminal reports the pointer
only when it changes cell, so a row chosen with the arrows stays chosen while
the mouse rests, and the theme picker previews what the pointer passes over,
as it does for the wheel.

Text selection stays one modifier away, since every common terminal lets Shift
override a program's mouse capture. `mouse = "off"` restores the milestone 1
behaviour for anyone who prefers the host's own selection: the mouse is captured
only while in WM mode.

### Configuration: Lua for behaviour, TOML for looks — from day one

- **`init.lua`** is the config *and* the extension API: `ranma.set`, `ranma.bind`
  (a string action or a Lua function), `ranma.unbind`, `ranma.unbind_all`,
  `ranma.on(event, fn)`. The built-in defaults are themselves an `init.lua`
  (`assets/init.lua`) that runs first, so the user's file only states differences and
  `ranma --dump-config` is the reference.
- **Themes are TOML data** that inherit from another theme (the built-in `default`
  unless they say otherwise), so a theme can be two lines.
- **Everything is validated at load.** Unknown settings, keys, actions, events,
  theme keys and colours are errors carrying the file and line. A typo that silently
  does nothing looks like a ranma bug, not a config bug.
- **Lua never runs on the hot path.** Not per frame, not per byte of output — only
  on binds, hooks and (later) throttled bar-widget ticks. The renderer reads plain
  Rust values.
- **Hot reload**: the config directory is watched with inotify (no polling, no
  idle cost), saves are debounced by 150 ms because editors write in several steps,
  and the config is rebuilt in a fresh Lua state and swapped in only if it loads.
  Otherwise the old one stays and the error is shown in the bar. Never crash on a
  bad config. **At start too** (2026-11-05, card c470): with no old config to
  keep, ranma exited, and a shell that starts it fell back to a plain shell
  whose message the terminal's first frame cleared. Now it starts on the
  built-in defaults, says why in an urgent toast that stays until a config
  loads, logs it whole, and the watched directory loads the fixed `init.lua`
  on the save that fixes it. `--check-config` still fails, which is what
  `install.sh` asks it. And `ranma.set { profile = "..." }` is the profile a
  start begins in (`ranma.use_profile` at load is refused: a load is not a
  switch); a reload and an upgrade keep the one in use, so a switch holds. An
  upgrade keeps it by carrying it in the handover and loading for it (card c477,
  2026-11-06): the handover never had it, so for a day this sentence was untrue,
  and a server, upgraded far more often than started, went back to none at each
  install. The setting is not consulted there, or a switch to none would not
  hold.
- **Lua at run time** (actions, notify, toast, state, client, profiles) exists
  only while ranma is calling into Lua, so a config cannot act on a window
  manager that does not exist yet. Actions a hook runs can fire more hooks; the
  chain stops at four levels. What the run-time API grows into is the next
  section.

`doc/CONFIG.md` is the user-facing reference.

### Plugins: Neovim's shape, in Lua (2026-10-08)

Until now, ranma's Lua was a config: one `init.lua` saying how *this* ranma
behaves. From here it is also the **extension language**. Anything that
is not part of ranma's vision (an agent integration, a scrollback history
picker, link tooltips, autorun rules) lives *outside the repository* as Lua
plugins, the way Neovim's ecosystem lives outside Neovim. The core's job is to
expose primitives general enough that those plugins never need a patch to
ranma. This replaces "Lua hooks cover the things actually wanted" and the
three-function run-time API.

**What stays the same, and is the point:**

- **Lua never runs on the render or PTY path.** Not per frame and not per byte.
  Lua runs on binds, events, timers and callbacks. Anything a plugin draws
  (a tooltip, a panel, a badge) is a plain value Rust draws. A primitive that
  needs Lua per frame or per byte is refused, however useful.
- **Strict at load.** A plugin's unknown option, event, action or theme role is
  an error naming the file and line, exactly as in `init.lua`.
- **No WASM, no native plugins.** Native code would defeat `install.sh`'s
  check-and-restore and `ranma upgrade`'s in-place exec. WASM is a large runtime
  for what Lua already does. A plugin that needs a stream (a pane's output as it
  arrives, heavy processing) is an external program driving ranma through the
  socket (`ranma action`, `send`, `capture`, `wait`, `popup`, `ranma lua`). That
  is the second extension mechanism, and there is no third.
- **No AI in the core.** An agent integration is a plugin built from events,
  pane reading and badges. The non-goal stands; what changes is that the
  plugin is now possible.

**Loading.** Neovim's layout, minus what ranma does not need:

- `<config_dir>/lua/` is on `require`'s path (`?.lua` and `?/init.lua`), so
  `require("history")` finds `lua/history.lua` or `lua/history/init.lua`.
- `<config_dir>/plugin/*.lua` is sourced automatically, in name order, after
  the built-in defaults and *before* `init.lua`. A user's `init.lua` therefore
  always has the last word over a plugin's binds and options.
- `<config_dir>/pack/*/start/*/` adds each package's `lua/` to the path and
  sources its `plugin/*.lua`, which is how a cloned plugin repository is used
  without copying files around. Installing is `git clone`. A plugin manager
  is itself a plugin: hako, which ranma brings along (below, "hako ships
  with ranma").
- `ranma.packadd(dir)` (2026-10-10) is Neovim's `:packadd`, and the one thing
  the core gives a plugin manager. Its packages live wherever the manager
  keeps them (hako: `~/.local/share/ranma/hako/`), and load only when
  the spec in `init.lua` asks, in its order, so `enabled = false`,
  dependencies and a `config` run after its plugin can mean something; a
  package under `pack/*/start/` loads whether it is wanted or not. The manager
  could `dofile` the files itself, and then one broken plugin would take
  `init.lua` down with it. Instead each file goes through the same sourcing
  as a start package's: dropped whole if it fails, listed in `ranma health`,
  toasted, and given **its own** 1 s, with `init.lua`'s clock stopped
  meanwhile (`Watchdog::run_apart`), so a slow plugin neither spends the
  config's time nor fails it. It returns `ok, err` rather than raising, so a
  manager can show the failure. Its `lua/` goes after the user's own (theirs
  still shadows), a second packadd of one directory, or of a start package,
  does nothing, and the directories are watched for a reload like the config
  directory. A package a plugin adds goes with that plugin if it then fails:
  the rollback is of everything the file did. Load time only: binds and
  options cannot be made later, so there is no lazy-loading to do.
- Every one of these directories is watched like `init.lua`. A save anywhere
  reloads the whole configuration in a fresh Lua state, as today.
- **A failing plugin is dropped whole, not half-applied.** Each plugin file is
  sourced against a copy of the configuration built so far, and its effects are
  kept only if it finishes. One that errors is named in the bar
  (`plugin agents.lua: ...`) and the rest still load. `init.lua` keeps its
  stricter rule: if it fails, the old configuration stays.
- **A plugin cannot hang the window manager.** Lua runs with an instruction
  hook (every 10 000 instructions, a clock read). A callback still running
  after 200 ms is aborted with an error, and a file still loading after 1 s.
  A loop in a plugin costs a toast, not the terminal. The hook's error is an
  ordinary Lua error, which `pcall` would catch, and a loop around a `pcall`
  would catch it forever, because the hook nearly always fires inside the
  call. So past the deadline, `pcall`, `xpcall` and `coroutine.resume` pass
  the error on. Rollback is a copy of the builder taken before each plugin:
  the Lua functions it holds are shared (`Rc<RegistryKey>`), so the copy is
  cheap. A failed plugin's Lua globals and `package.loaded` entries are not
  rolled back. Only what it gave ranma is.

**Options: one registry, read by everything.** `ranma.option(name, spec)`
declares a typed setting (`bool`, `int` and `float` with a range and a step,
`enum` with choices, `color`, `string`), with a default, a one-line `desc` and
a `group`. **ranma declares its own settings the same way**, so `ranma.set`,
`--dump-config`, the generated Lua types and the settings panel all read one
table instead of each keeping its own list. A plugin's options are namespaced
(`history.max_results`), set with `ranma.set` like any other and read with
`ranma.get`. Changing one fires `option_change`.

**How the registry holds values** (2026-10-08): it does not. An option is
metadata only: key, group, name, description, type, range, home. Values live as
TOML in three layers per home, merged the way a theme already merges over the
one it inherits. Each `ranma.set` is merged into a table as well as applied, so
the layers are what the built-in defaults left, what the files say, and what
`settings.toml` saved. A theme key reads from the resolved theme table, with the
panel's `[theme]` as one more layer of inheritance. Reading a value is walking a
dotted key, and writing one goes through `ranma.set`'s and the theme loader's
own strict parsing. So no option has a getter or setter to keep in step, and the
panel cannot set a value a file could not. A test fails if a setting or theme
key is in neither the registry nor its short list of keys left to the theme
file (per-side gaps, custom border characters, text attributes, the optional
colour roles). A colour's baseline is the theme in use, not the built-in one: a
theme sets every colour, and marking them all as changed from the default would
say nothing.

**The settings panel** (`settings`, after tuios's) is a picker over that
registry: every option, grouped, with its value edited in place (toggle, cycle,
slider, swatch), the description of the selected one below and a mark on
values that differ from the default. Its design comes from
`doc/briefs/done/SETTINGS_PANEL.md`. **What it saves goes to
`<config_dir>/settings.toml`, never into `init.lua`.** That file is ranma's,
applied after `init.lua`, and strict like a theme. ranma does not rewrite
code a person wrote, and a UI that edits a file nobody can then read is
worse than no UI. The panel marks values `settings.toml` overrides, so "why
is my `init.lua` ignored" has an answer on screen.

The panel edits looks too (border style, gaps, dimming, colours), because
tuios's panel is useful mostly for those. **Theme keys are not moved into Lua
options.** They stay TOML, and the registry describes them read-only so the
panel can type them. An edit goes into `settings.toml`'s `[theme]` table, an
overlay applied over the theme in use. A theme rendered by a template
(matugen) keeps being rendered, and the overlay wins. Theme names in the
overlay obey the same rule as any theme key: strict, and known to the
installed binary.

**Primitives, by kind.** Each is general, and each carries the plugin that
asked for it as its first user:

| Kind | Primitive | First user |
| --- | --- | --- |
| Read | `ranma.pane(id)`: `:lines(a, b)`, `:search(regex, opts)` over the screen and scrollback, `:link_at(row, col)`, `:cwd()`, `:program()`, `:marks()` (OSC 133 prompts) | history picker, link tooltip |
| Act | `:scroll_to(line)`, `:send(text)`, `:copy_mode(at)`, `:focus()`; `ranma.panes()` | history goto |
| Events | `command_started`, `cwd_change`, `title_change`, `bell`, `pane_idle` (output stopped after activity), `option_change`, `hover` (only when the cell under the pointer changes, after 150 ms still), and plugin-defined `user:<name>` through `ranma.emit` | agents, autorun, tooltip |
| Watch | `pane:watch(regex, fn)`: Rust matches lines as they complete, at most every 100 ms, and Lua runs only on a match | agents ("Do you want to proceed?") |
| Draw | `ranma.picker{items, on_select, preview}`, `ranma.panel{...}` (a float of lines with roles), `ranma.tooltip(anchor, text)`, `pane:badge(text, role)` in the border title | every UI plugin |
| Time | `ranma.defer(ms, fn)`, `ranma.every(ms, fn)`, `ranma.spawn(argv, {on_exit, on_line})` off ranma's thread | anything that shells out |
| State | `pane.vars` (a table that lives as long as the pane), `ranma.store(name)` (persisted across restart and upgrade, under the state directory) | agents, history |
| Keys | which-key folders and groups (`ranma.bind("g", { folder = "git" })`, `"g s"` inside it, nested; `{ group = "plugins" }`), user modes (`ranma.mode(name, { binds, label, hint, on_enter, on_exit })`), user commands in the `:` palette (`ranma.command(name, fn, { desc, complete })`) | which-key folders, plugin keymaps |
| Develop | `ranma --dump-types` (LuaLS annotations for every function, event and option), `ranma lua 'expr'` (evaluate in the running server, print the result), `ranma health` (each plugin: loaded, failed and why, timings) | writing plugins in nvim |

**Pane handles** (2026-10-08) are a snapshot plus a `Weak` to the pane's
terminal: fields are what ranma knew when the call began (filling them reads
nothing from `/proc`, since it happens before every call), and text is read live
under the terminal's lock, which the app thread never holds across a Lua call.
`cwd()` and `program()` read `/proc` only when asked. Lines use alacritty's
numbering (0 is the screen's top row, scrollback negative) rather than an
invented absolute one: alacritty keeps no count of lines ever written, so any
"absolute" number would be this one under another name. Acting goes into the
same ordered queue as `ranma.action`. A search is bounded (1000 hits) because it
runs on ranma's thread. It scans rightward and keeps the newest hits: scanning
leftward reports every shorter match that ends inside a longer one. `link_at`
and `marks` wait for the cards that need them (tooltips and OSC 133 positions).

**Timers and processes** (2026-10-08) live in a table the configuration owns
(`jobs.rs`). A timer is a deadline in the loop's `next_deadline`, so none set
means no wakeups. Timers made while loading go into the builder, so a failing
plugin's go with its copy, and they start when the configuration swaps in. A
spawned process is read on threads that send events, lines batched 50 ms at a
time, so a chatty process costs a call per batch, not per line. Job and timer
ids are one process-wide sequence: a job's exit can arrive after a reload, and
an id the new configuration reused would reach the wrong callback. Dropping a
configuration signals its jobs' process groups. `spawn` is refused at load,
because `--check-config` loads the configuration too. An `every` that errors is
stopped: at 50 ms, an error a tick would bury the bar.

**Exporting what the panel saved** (2026-12-04, card c490, "Export the
settings panel's overrides: as files, or merged into init.lua and the
theme"). `settings.toml` keeps a person's settings outside the files they
keep (their dotfiles). `export_settings` moves them out, in one of two ways
the owner asked for:

- `files` writes files of ranma's own: a Lua module (`lua/panel_settings.lua`,
  one `ranma.set`) for `init.lua` to `require`, and an overlay theme
  (`<theme>-panel.toml`, which `inherits` the one in use) for the theme keys.
  **Theme keys still do not become Lua options.** The overlay keeps them in
  TOML. A file without ranma's first line is the person's, and the export
  refuses to write over it.
- `merge` **writes into the person's `init.lua` and theme file**, which
  reverses "ranma does not rewrite code a person wrote", but only for this
  one action, which says which files it will change and waits for `y`. It is
  kept narrow so that it stays safe:
  - It writes over a value only where a top-level `ranma.set` table already
    has a plain value (found with a lossless Lua parser, `full_moon`).
  - Anything else goes into one marked block at the end of `init.lua`.
  - Theme files are edited with `toml_edit`, so their comments survive.
  - Code (a computed value, a set inside a function) is never written over.

**Both ways are checked, not trusted.** After writing, ranma loads the
configuration without `settings.toml` and compares every option with what it
was. A merge that differs is put back, every file of it. Only a check that
matches leads to the question whether to clear `settings.toml`. A static
analysis of `init.lua` could not promise this: a later `ranma.set` in a
function, or a plugin's opts applied after it, can win over the value the
export wrote, and the load is what tells. Writes go through symlinks, and
each is a write and a rename beside the real file: a dotfiles checkout links
`init.lua` in, and a rename over the link would have unlinked it.

**The settings panel, as built** (2026-10-09, from `doc/handoffs/done/SETTINGS_PANEL.html`):

- `src/settings.rs` is a port of the handoff's script, function by function
  (`drawRow`, `drawHead`, `drawPanel`, `drawHelp`, `drawPeek`), drawing theme
  role names into a grid. The tests feed it the handoff's own sample registry
  and compare every scene with `doc/handoffs/done/SETTINGS_PANEL_MOCK.txt`, the
  handoff rendered by its own code: ten 80×24 states in two border styles,
  five 200×50 views, and the rows at every list width.
- An edit is applied by rebuilding the settings and the theme from what they
  were when the panel opened, with every unsaved edit over them, through
  `ranma.set`'s and the theme loader's strict parsing. A refused edit is taken
  back and its reason shown. Saving writes only what differs from what the
  files say. An edit that comes back to the file's value leaves
  `settings.toml`, so a `◆` never marks a value that wins over nothing. The
  config watcher's reload then reads it back as a start would.
- The panes really are laid out in the space beside the panel, so programs get
  a resize when it opens and when it closes. That is what makes the live
  preview of gaps and borders true. (The handoff's sample git log says
  "crop panes, never resize". Its drawing re-lays them out, and the drawing is
  the decision.)

Where it departs from the handoff:

- No default key at first: a `p` bind would have added a row to the
  which-key hint, whose layout was pinned to its own handoff. `p` since
  2026-10-09 (see "Every action has a key").
- The registry is ranma's, not the mock's: real ranges (scrollback to
  1 000 000, not 100 000) and real descriptions. The mock's `mpris` and
  `battery` groups were samples of how plugin groups look.
- The which-key hint delay is "off" at the slider's left end, as drawn, and is
  saved as `false`, as ranma spells it.
- Typing a value is drawn for every type the way the mock draws it for a
  colour. The hint text for numbers ("a whole number from 0 to 8") is ranma's.
- The per-side outer gaps, the custom border's characters, text attributes
  and the optional colour roles are not in the panel (`options::NOT_IN_PANEL`).

What it does not do yet:

- The mouse over the panel: clicking `‹ ›` does nothing. A click only gives
  the panel the keyboard (see "The slot can let go of the keyboard"), and a
  drag selects its text ("Text in the slot is selected with the mouse").
- Setting a value back to unset over a file that sets it cannot be saved.
  TOML has no "unset", so the panel says to remove it from the file instead.
- A profile switched while the panel is open drops its live edits. Closing
  and reopening shows the truth.
- Toasts are drawn under the panel while it is open.

**Plugin screens, as built** (2026-10-09, from `doc/handoffs/done/PLUGIN_PANEL.md`):

- `src/screen.rs` ports the handoff's script function by function, drawing
  theme roles into the settings panel's grid. Tests compare it with
  `PLUGIN_PANEL_MOCK.txt` for every scene ranma draws: the four sample
  screens at 80×24 in two border styles, their keys card and peek, 200×50,
  the nested 40×15, the block chart, the badges and their ladder, and both
  tooltips. `src/luascreen.rs` reads `ranma.screen`'s table as strictly as a
  config. `src/app/screen.rs` gives it the slot it shares with settings.
- A screen floats over the workspace in settings' place, and resizes nothing.
  Panes it covers stay covered while it has handed the keyboard to them.
  The handoff's reason: the agents list is opened and closed all day, and a
  resize would reflow every agent's program each time.
- Updates are coalesced to one redraw per 100 ms (ranma's own frame cap is
  8 ms), and `on_query` runs 150 ms after typing stops. The handoff left both
  open.

Where it departs from the handoff:

- `o` opens the real settings panel, filtered to the plugin's group (`4 of 64
  options`, `esc back to agents`). The handoff drew that scene with the
  screen's own code. Settings has its own handoff and tests, and two drawings
  of one panel would drift, so that scene is not compared cell for cell.
- A key ranma keeps is an error when `ranma.screen` is called, not "at load":
  screens open at run time.
- The tooltip mocks' key line (`ctrl+click open`) names keys ranma does not
  have. Links open from hints (`leader o`). A tooltip shows whatever the
  plugin passes, and the link plugin will pass the real keys.
- A badge names its owner: `pane:badge("agents", "?", "waiting", "urgent")`.
  ranma cannot reliably tell which plugin is calling, because a helper in
  `lua/` blurs it. Badges keep the order owners first set one, which is
  stable as states change, as the handoff wants. They are cleared on a
  reload, since the plugins that set them start over.
- The badge ladder cuts ranma's title as a whole. The handoff's step "the
  title's name goes, its index stays" assumes a title made of an index and a
  name. ranma's title is the user's `title_format`, so there is no index to
  keep apart from it, and that step drops the title.
- `pane:link_at` reuses hints' link finder, now also reporting how many cells
  each link covers. It looks two rows either side, so a URL wrapped across
  rows is found from either half. It also hands back the link's `text`: a
  plugin that sliced `:lines()` by `col` and `span` cut characters in half
  (columns are cells, Lua strings are bytes), and the invalid UTF-8 failed
  the hook on its way back into Rust.

**Tooltips wrap inside 52 cells** (2026-12-08, card c484). The handoff caps
a tooltip at 52 cells, border and padding included, because it is "a small box
anchored to one cell": it sits over the very text it explains, and a wider one
would hide more of the pane than the thing it describes. It said nothing of a
line longer than that, and the port cut it, so linkhover's addresses lost
their ends. Now a longer line wraps inside the cap rather than widening the
box (`TOOLTIP_MAX_W`, `screen::wrap_tip`): at spaces, which are dropped; a
word longer than a row (an address) starts a row of its own and is broken at
each row's end, as a toast breaks one; columns are counted in cells, so a
wide character takes two and is never split. Wrapping keeps the cap of three
lines a plugin may pass (keys included): that limits what a plugin says, the
rows it wraps into are ranma's business, so every plugin is spared knowing
the width. A taller tooltip still goes below the anchor when it fits, else
above; when it fits on neither side it takes the roomier one (below on a tie)
and its last row ends in `…`, so it never covers the bar or the anchor's
row. With no room for even one row it is not drawn.
The cost: cutting a link in the middle (`trunc_mid`, the handoff's
`https://github.com/mas…doc/CONFIG.md#plugins`) stays a plugin's choice, and
a plugin that wants the whole address now gets it at the price of rows.

Not done yet: the handoff's rule that the nested-ranma label gives way to
badges when both share the title's edge (bar on top, title on top). Each still
lays itself out on its own there. The two only meet in that configuration.

**The slot can let go of the keyboard** (2026-10-25). The settings panel and
plugin screens had the keyboard for as long as they were open, so reading a
Kumiko card meant closing it to type, and opening it again to read on. Now the
slot hands the keyboard to the panes and stays open. A click on a pane does
it, and so does any action that moves the focus (`leader` arrows, a new
pane, another workspace), because a focus move means "type there". `settings`
(`leader p`) toggles it either way, and a click on the slot takes it back.
Opening a screen or the panel, and settings asking about unsaved edits, give
the slot the keyboard, since each of those wants an answer.

- **The leader always reaches this ranma** while the slot has the keyboard,
  and never goes to a ranma in the focused pane. The slot belongs to this
  ranma, and without the leader no key could leave the slot. Global binds
  still go to the slot: a screen may bind `alt+` keys.
- `leader p` reuses `settings` instead of adding an action with a key of its
  own. A new default key would have added a row to the which-key hint, whose
  rows are pinned at 80×24 ("Every action has a key"). Its old meaning with a
  screen open (close the screen, open settings) was reachable only from the
  palette, and `o` on the screen already opens its plugin's options.
- **Unfocused, the slot draws its frame as `border_inactive`.** That colour is
  swapped in after the handoff's drawing, so the ports stay cell for cell. The
  focused pane's cursor shows again unless the slot covers it.
- `q` closes a screen, as it already closed settings, unless the plugin binds
  `q`. It is not in `RESERVED`: a plugin with a `q` of its own would start
  failing at `ranma.screen`. The footer and keys card do not list it: they are
  the handoff's drawing, and settings has never listed its `q` either.

**Text in the slot is selected with the mouse** (2026-11-03). Capturing the
mouse took the host's selection away, and panes got ranma's own selection to
make up for it, but the slot never did: its mouse only picked a row and
scrolled, so a Kumiko card's text could be read beside the shell and not
copied without Shift. The slot is a grid ranma draws, not a terminal, so
alacritty's selection has nothing to work on there; `src/app/slotsel.rs`
selects over the drawn grid instead, with the panes' gestures:

- A drag selects, a double click a word (alacritty's separators), a triple
  click a line; the release copies over OSC 52 and says `copied N
  characters`. The `copy` hook hears it as `source = "slot"`, with no pane.
- **A press still does what it did**: it picks the row under it and takes the
  keyboard. Only moving off the pressed cell, or clicking again, selects, so
  a click on a row never leaves a highlight behind.
- The selection stays inside the slot's frame, in reading order (rows between
  the ends are taken whole), and a drag that leaves the slot is still the
  slot's: dragging over a pane does not focus it or hand it the keyboard.
- Copied text loses each row's trailing blanks and the slot's own left
  margin (the least indentation of the rows that start at the frame), so a
  card's body pastes as written, its indentation kept.
- It goes on the next press, a key or paste to the slot, or the wheel over
  it, since the text moves under a selection that would stay put. A plugin
  updating its screen keeps it: the agents list updates every tick, and a
  highlight that vanished mid-drag would make that screen unselectable.
- Both slots draw through `App::slot_grid`, so what is copied is exactly what
  is painted.

**What the plugin manager's screen added** (2026-10-10, from
`doc/handoffs/PLUGIN_MANAGER.md`, card c196). The manager (hako, a plugin in
its own repository) needed five things a plugin could not draw, and they went
into the screen for every plugin, not into it:

- **A meter value**: the slider without arrows, a task's progress in its row
  (`fetch ━━━●── 60%`), or a word and a time with no fraction. A progress block
  per row would have doubled the list.
- **An ask** (`s:ask`): the settings panel's unsaved-changes question, given
  to plugins. Only its keys and `esc` work while it stands, so a deletion is
  never one stray key away: the first key asks, a different one answers.
- **An input line** in an ask, in the filter's place, so typing `owner/repo`
  happens on the screen it belongs to rather than in a centred prompt.
- **Paired keys** (`u/U update`), so 80 columns hold a row's three keys.
- **One step back** (`s:push`): `esc` pops instead of closing. The app keeps
  the covered view's callbacks beside it, since a pushed body's rows have
  functions of their own. Since hako's Browse (2026-10-11) a push may answer
  its own filter (`filter = "plugin"`, `on_query`): a catalogue is searched by
  description and tag, which matching names cannot do. The screen's
  `on_close` carries over to the pushed view, which used to drop it: a screen
  closed from a pushed log never told its plugin. And `on_back`: `esc` pops a
  view without the plugin asking, and a plugin redrawing in the background
  (an install's progress) has to know which view it is drawing.

Plus `on_click` on a plugin's bar module (built-in modules were already
clickable).

Where it departs from that handoff:

- The handoff said `o` scoped to the selected plugin "needs no new primitive,
  it is the plugin passing a group to the same call". The group was fixed when
  the screen opened, and there is no hook on a selection change to move it,
  so rows got a `group` of their own.
- **A reload now closes a plugin's screen**, without its `on_close`. A screen
  holds functions of the Lua state a reload replaces; left open, it was drawn
  with callbacks into nothing. The handoff could not know, and the manager
  reloads after every install. A plugin that wants its screen open across a
  reload opens it again when it loads.
- When a plugin's keys card explains `o` itself, ranma's own `o` line in the
  card is left out (the mock's card has one `o`, the plugin's).
- The handoff put the ask's typed line on the screen (`S.input`); here it is
  part of the ask (`input = { ... }`), because the line exists only while an
  ask does, and its `enter` is one of the ask's answers.

Tests compare every scene of `PLUGIN_MANAGER_MOCK.txt` that is the screen
(the list at 80×24, 200×50 and 40×15, keys card, peek, the sync's ask and its
run, first run, adding, removing both ways, cleaning, the log), in both border
styles, from a Rust port of the script's scene data
(`src/screen_manager_tests.rs`). The bar module and toast scenes are the
plugin's to draw and are not compared here.

**Pickers and prompts** (2026-10-08) are ranma's own `Picker` with a kind of
their own and an item target that is an index. The Lua items table is kept in
the registry while the picker is open, so `on_select` gets the item the plugin
gave, extra fields and all, and ranma never has to model what a plugin's item
means. The hooks are taken out of the app before the callback runs, so a
callback can open the next picker (prompt, then list, as the history example
does).

**Tools** (2026-10-08): the LuaLS annotations are written by hand
(`assets/ranma.d.lua`), not generated, because what makes them useful is the
prose and the option shapes, which no reflection over the `ranma` table can
recover. A test holds the file to the code. Every key of the real table and
every event must appear, and every function the file describes must exist, so
it fails the build instead of drifting. `ranma lua` is a socket query run
through the same `call_lua` as a bind, under the same watchdog. An expression
is tried before statements, which is what makes it a REPL.

**State** (2026-10-08): `pane.vars` is a Lua table per pane id, held in the
Lua state's registry and cleared when the pane ends. A reload starts the Lua
state over, and the vars with it. `workspace.vars` is left out: there is no
workspace handle to hang it on, and a workspace's number is not an identity
(panes move, sessions renumber nothing but hold their own). `ranma.store(name)`
is the state that lasts, a JSON object per name under the state directory,
written whole and atomically on each `set`. It is small on purpose: a file
rewritten on ranma's own thread is not a database, and the 1 MiB ceiling says so.

**Events** (2026-10-08) cost nothing until a hook asks. `pane_idle` keeps an
account of output only while a hook for it exists, and re-arms the wakeup of a
pane printing out of sight once a second. Without that, a hidden pane's first
wakeup is also its last until it is drawn, which is how hidden panes stay
free. `cwd_change` comes from OSC 7 when the shell sends it, else from `/proc`
when a marked command finishes (`cd` is a command). There is no polling for it.
`hover` is debounced to 150 ms at rest on a new cell. `command_started` and OSC
7 are two more marks in the PTY scanner, which already looks inside every OSC.
A plugin's own events (`user:<name>`) run synchronously inside the emitting
call, as Neovim's `User` autocommands do, with a depth limit for loops.

**Shell marks in the grid** (`pane:marks()`, 2026-10-11). Where a prompt or
a command's output starts is a position in the grid, and nobody can read it
when the mark goes by: the PTY scanner sees the bytes before the emulator
parses them, on the emulator's thread, which holds the terminal while it
reads. A line taken on the UI thread when the mark's event arrives is a
race (a command's output is usually parsed by then). So the scanner tags the
next character printed after a mark with an OSC 8 link of ranma's own
(`ranma:133:7:D2.A`, numbered so two alike are two marks), and the grid
keeps it on that cell: through scrolling, through reflow on a resize, and out
with the scrollback, so `pane:marks()` is bounded to what is still there
without anything to prune. A prompt's tag (`A`, `B`) stays open until the
next mark instead of covering one cell (2026-10-11, c239): shells draw their
prompt again over itself (powerlevel10k's transient prompt on Enter, zsh on
every resize, PROMPT_SP's `%`), a one-cell tag drawn over was gone, and with
the user's own p10k setup `marks()` was always empty. Inside the run every
redraw is tagged again. A `B` in a prompt ends the `A`'s run, so it carries
the prompt (2026-11-01): its tag holds the `A`'s number and marks after a `^`
(`ranma:133:9:B^7.D0.A`), which `marks()` reads only when the `A`'s own tag
is gone. powerlevel10k draws its two-line prompt again from the top right
after its `B` (`reset-prompt`), under the `B`'s tag, and once the dotfiles'
prompt sent a `B` (for vi.ranma's `pane:cursor().input`) every `A` was drawn
over and `marks()` was empty again. The carried copy rather than keeping the
`A`'s run open past the `B`: the `B` has to start where the typing does, and
the scanner cannot tell a redraw from typing. An output's tag (`C`) stays one cell; output is not
redrawn, and a command that printed nothing (its `C` on a `%` zsh then
erases) reads as output where it finished. The tag goes
on a printed character only, never inside a sequence (a CSI's parameters or
an `ESC ( B` are followed to their end first), and never while a program's
own link is open (it would end it). Hints and `link_at` leave `ranma:133:`
out, and the renderer draws links as plain cells, so a tag shows nothing.
`pane:marks()` reads the cells' links, which costs a scan of the scrollback
per call: a plugin's key or hook, not a frame.

**Watching a pane's screen** (`pane:watch`, 2026-10-09). The design first
said "Rust matches completed lines". That was wrong for the agents it is for:
a TUI such as Claude Code redraws a region, and its "Do you want to proceed?"
is never a completed line of output. So a watch matches the **screen**: news
is a match on a row whose text was not matched at the last look. A prompt that
stays, or scrolls up a row, fires once; one that goes and comes back fires
again. It stays off the PTY path. A wakeup only marks the pane, the look
happens at most every 100 ms in the app's loop, over the screen's rows alone,
and a pane nobody watches is never looked at. A hidden watched pane gets its
wakeup re-armed at each look, which is at most ten a second while it prints.
Measured before shipping, with a 2 000 000-line flood (`seq`), three runs
each, the server's CPU ticks: no watch 60–64; a watch that never matches
50–65; a watch matching every row (118 Lua calls in the flood) 63–69. Free
unused, cheap used, so it shipped.

What this does not add: Lua bar widgets on a per-frame tick (modules stay
cached, as below), Lua key filters that see every keystroke, and Lua-drawn
cells. The renderer reads plain Rust values, as before.

### The bar: waybar's shape, without waybar's configuration

Waybar is the model for what a bar *is* — modules on three sides, some built in,
some yours, some running commands on a timer — and the warning for what
configuring one should not be: a JSON file for layout, a CSS file for looks, and
the two kept in sync by hand. So:

- **Layout and behaviour are Lua**, in the same `init.lua` as everything else:
  `ranma.bar { left = {...}, center = {...}, right = {...} }` and
  `ranma.module(name, { render | exec, interval, format })`. A module is a
  function or a command; there is no module type system to learn.
- **Looks are theme roles**, not a stylesheet. A module picks a named style:
  one of the four every theme has (`normal`, `dim`, `accent`, `urgent`), or
  one the theme declares (`[roles.git]`, 2026-10-12); the workspaces module
  and the mode indicator have their own keys. Still roles, not selectors: a
  role is a name a module asks for and a theme answers, so nothing matches
  modules by position or class. The four stay the floor every theme styles; a
  theme's own roles are for its own modules, and a module asking for one the
  theme lacks shows `unknown style` where it would be, as a typo always did,
  rather than falling back quietly. Roles carry colours and text attributes,
  and modules can sit on a background between two caps (see "Looks: what
  tmux lets you style").
- **Built-ins are configured, not replaced.** `ranma.module("workspaces", {...})`
  takes the built-in's few options; anything else is an error naming what it does
  take.
- **Budgeting, not dropping.** Space goes to the right side first, then the left;
  the centre gets the gap. Overflow is cut with `…` at a known place, instead of
  the last module silently disappearing (tuios #181).
- **Drawing never runs a module.** Lua and exec modules run on their own schedule,
  aligned to the wall clock, and their output is cached; a frame reads the cache.
  State-driven Lua modules (no interval) re-run when focus, workspace, mode, title
  or the pane count change — not per frame. A result that did not change does not
  cost a frame.
- **A workspace without a name is named after its program**: ` 3:nvim `, the
  foreground program of its focused pane (the terminal's foreground process
  group, from `/proc`), so the bar says what is where without naming anything by
  hand. A given name wins; `label = "number"` turns it off. The read is not free
  and a frame must not pay for it, so it happens off the draw: after a pane's
  output or a key, at most every 500 ms, into a cache the frame reads. A key also
  earns one read 500 ms later (the Enter that starts `nvim` arrives before nvim
  does). Only events schedule reads, never a read, so an idle ranma stays at zero
  wakeups. The foreground program, not the title: titles are whatever the shell
  last set (`user@host: ~/dir`), and the program is what you would name the
  workspace yourself.
  **A connection is named for where it goes** (2026-09-29): ` 1:vps `, not
  ` 1:ssh `. Every ssh workspace used to read the same. The name is the
  destination the `ssh` command line gives (the one the title reads,
  `ssh_destination`), because that is what was typed and so what is
  recognised: a server's own hostname is often something nobody types.
  With no plain `ssh` to read (mosh, a wrapper), the host a ranma on the far
  side puts in its mark stands in. A ranma running locally keeps the name
  `ranma`, since its workspaces are its own and not a host's. It is the same
  cached read, so it costs a frame nothing.
- **cpu and mem are built in** (2026-09-29, from tuios's `show_cpu` and
  `show_ram`), not left to an exec module, because a shell started every two
  seconds is exactly the cost built-ins avoid: they read `/proc/stat` and
  `/proc/meminfo` on their own tick, on the UI thread, which takes
  microseconds. They are defined by naming them in the bar. **A timed module
  ticks only while the bar shows it**, a rule that came with them: the
  default config defined `clock` without showing it, and it woke ranma every
  minute for nothing.
- **Exec modules cannot hang ranma.** They run on their own thread, in their own
  process group, one run at a time per module, and a 5-second timeout kills the
  whole group, so a grandchild holding the output pipe open cannot wedge the read
  (tuios #141).

### Looks: what tmux lets you style

(2026-10-07.) A theme used to be colours, a border style, gaps and a
separator, on the grounds that a stylesheet is configuration nobody can keep
in sync. tmux shows what people actually reach for, and nearly all of it is
not a stylesheet: an attribute on a role, a line set, where a title goes. So
the theme takes those, still as **roles**, never selectors, and every new key
is optional or has a default in the built-in theme, so a theme written before
(one rendered by matugen, say) loads unchanged and looks the same.

| tmux | ranma |
| --- | --- |
| `*-style` attributes | `[styles]`: a list of attributes per role (`bold`, `dim`, `italic`, `underline`, `reverse`, `strikethrough`). Colours stay in `[colors]`, so a palette template never has to know about them. |
| `pane-border-lines` | `border.style` gains `ascii`, and `custom` with six `border.chars` |
| `popup-border-lines` | `border.floating_style`, for floats and popups; unset, `border.style` |
| `pane-border-status`, `pane-border-format` | `border.title` (`top`, `bottom`, `off`), `border.title_align`, `border.title_format` with `{title}`, `{index}`, `{program}`, `{cwd}` |
| `pane-border-indicators` | `border.indicator = "arrows"`: arrows on the focused pane's edges, pointing in |
| `window-style`, `window-active-style` | `panes.inactive_bg`, `panes.active_bg`: the ground a program leaves as the default background |
| `mode-style` | `colors.selection_fg`, `selection_bg`; unset, reversed as before |
| `window-status-format`, `-current-format` | `bar.workspace_format`, `bar.workspace_current_format`, with `{n}` and `{name}` |
| powerline status lines | `colors.module_bg` / `module_fg` and `bar.module_left` / `module_right`: each module on its own ground between two caps, `bar.module_padding_left` / `_right` cells inside them; `bar.chip_left` / `chip_right` round the filled chips inside |

**Formats have placeholders and optional groups, and nothing else.** A part in
`[...]` shows only when every placeholder in it has a value, which is all a
workspace label needs (` {n}[:{name}] `, so an unnamed workspace is ` 3 `);
`[[` and `]]` are literal brackets. tmux's `#{?...}` conditionals and its
format language are left out: logic belongs in Lua modules, and a second
language inside the theme is exactly the stylesheet this section avoids. An
unknown placeholder is an error at load, as an unknown key is.

**`status-justify` is not a key**: where the workspaces sit is already where
`ranma.bar` puts the module (`left`, `center`, `right`). Multi-line status
bars, tmux's `status 2`, are not planned: the bar is one row on a desktop, and
the three-row large bar exists for touch.

**The caps are drawn by ranma, not typed into module text**, so a module's
text stays plain and clickable, the ground is filled under each module's whole
width, and filled pieces inside it (the current workspace, ` WM `) keep their
own background. The nested workspaces an outer bar expands are one module, so
they sit between one pair of caps; they keep their compact form rather than
the workspace formats, whose room the nested bar's ladder already budgets.

**Filled chips get caps of their own** (2026-10-12): `bar.chip_left` /
`chip_right` go either side of every filled piece (the current workspace, a
`pane_strip` tab, the mode), drawn in that piece's ground on the module's,
so a round current workspace sits inside a round module, as the README's
screenshot has it. They were asked for after the screenshot turned out not to
be reproducible: a theme could round a module but not what was inside it.
Like the module caps they are drawn by ranma, take the chip's click, and are
empty by default, so no existing theme changes. `bar.module_padding_left` and
`_right` (0-4) put blank cells inside the module caps, a side each, which a
module's own text cannot do for the built-ins. On a side with no padding, a
chip that ends the module takes the module's cap's place: both caps there
would draw a ring of the module's ground around the chip, which says nothing. The large bar keeps square chips: `enlarge` pads them to a
thumb's width over all three rows, and a one-row cap would sit beside a
three-row chip.

**The theme colours what runs in the panes too** (`[palette]`, 2026-10-12).
A theme used to colour ranma's chrome only, and every program drew with the
host terminal's sixteen colours: a matugen theme matched the borders and the
bar but not nvim, and the same ranma looked different in kitty, Windows
Terminal and Termux. ranma already resolves every cell's colour itself (that
is how `dim_unfocused` mixes real RGB), so the palette is one more layer in
that lookup: **a program's own change first** (OSC 4, 10, 11: a program that
sets its colours knows what it wants), **then the theme's palette, then the
host's**. Decided with it:

- **`#rrggbb` only.** The palette is what an index or a name resolves *to*,
  so `color1 = "red"` would define red as itself; it is an error.
- **The sixteen, the foreground and the background, not the 256.** The cube
  and the grey ramp (16-255) are fixed by xterm and nobody themes them, and
  truecolor text is exactly what the program asked for.
- **The background is a ground, not a table entry**: it goes where
  `panes.active_bg` and `inactive_bg` go, with them winning, so a theme can
  set a palette and still tell the focused pane apart.
- **Off unless set.** An empty palette takes the old path untouched: no
  table is built, so a theme without one costs nothing per cell.
- The cursor is left out: the host draws it, from its own settings or a
  program's OSC 12.
- `theme_colors = "outer"` carries `[colors]` only, as before. Whether an
  inner ranma should take the outer's palette too is a question for when
  someone wants it; the inner's own theme applies meanwhile.

**Gradient borders, one colour per cell** (2026-10-12), Hyprland's
`col.active_border = a b 45deg` in a terminal's terms. A border is a row of
cells and each can have its own colour, so it is a gradient in steps: fine on
a long edge, visible bands on a short one, and nothing like a pixel
gradient; the docs say so. Decided with it:

- **Separate keys, `border_*_gradient`**, not `border_active` taking a list:
  that key is one colour to the settings panel, to the colours an inner ranma
  borrows, and to every theme written; a second key leaves all of them as
  they were.
- **Per pane**, over its own border, as Hyprland does per window; a row
  counts as two columns, so an angle looks like the angle.
- **Static.** It is computed when the border is drawn, which is on change
  only, and never rotates: that would be the animation the rendering rules
  leave out.
- **Never in WM mode.** The focused border's one mode colour is how you know
  where the next action goes.

**A border title naming `{program}` or `{cwd}` costs a frame nothing.** Both
come from /proc, so they are read where the workspaces module's program
names are, after a key or a pane's output and at most every 500 ms, for the
panes on screen, and only when the format names them. Idle stays at zero
wakeups (the smoke test measures it with such a theme loaded earlier).

### Floating panes and the scratchpad

Floats are free. A workspace has a floating layer over its tree: panes with their
own rectangles that overlap as they like, drawn after the tiles over a cleared
area, raised when focused. A new float cascades — it opens a few cells down and
right of the topmost one — so a pile of them shows every title bar instead of
stacking exactly and hiding the ones below; `cycle_floats` raises the bottom one,
so repeating it walks the whole pile. Keyboard `move` shifts a float and `resize`
changes its size; the mouse drags it by its top border and sizes it by the right
or bottom one (anywhere, in WM mode), with the PTY resized once on release. A
float tiled again goes next to the tile it was over, and floated again returns
where it last floated. A focused float that closes hands focus to the float left
on top, never to a geometric neighbour: in a cascade the pane to the left is
the one buried under it, and focus on a pane you cannot see sends keys blind.
Whatever pane inherits focus is raised.

Keyboard placement goes by the workspace, not by cells: `float_size 60 40`
sizes a float in percent around its centre, and `snap` puts it on a half, a
quarter or the middle (tuios's snap layout, 2026-09-29). Both float a tile
first rather than refusing it, since asking where a pane goes is asking for it
to float. Halves split an odd width with the extra cell on the right, so
`snap left` and `snap right` tile the workspace exactly.

**A pane opened as a float never touches the tree** (2026-10-18). `ranma open
--float`, a `command` rule with `float`, and the only way a plugin had,
`exec` then `float_size`, all opened a tile and lifted it out: the tiles split
to make room, their programs got a resize, the float left, and they got
another (and, before the share fix in "The model", came back the wrong size).
Opening is now told up front: given a float size, or a rule that floats the
command, the pane is put in the floating layer as it is made and spawned at
its float's size, so neither it nor the tiles are resized. Rules are matched
before placing for that, and their `float` is then skipped when they are
applied to the new pane, since it is already done. **`ranma.open` gives a
plugin the same request** `ranma open` makes, with the same options under the
same names, read as strictly. It is queued like `ranma.action` and returns
nothing: the pane exists only once the callback has returned, and a plugin
that wants it hears `pane_open`. A `float` option on `exec` was the smaller
change and the wrong one: an action is a line a key runs, and `ranma open`
already had the whole vocabulary of where a pane goes.

The scratchpad is Hyprland's special workspace: one per ranma, shown over the
current workspace, and it is **all floats**. (It first tiled its panes inside a
centred box, a small tiled screen of its own; that was not what a scratchpad is
for — a place to throw a shell or two and move them wherever — and it went on
2026-09-28.) Its first pane opens centred at 80%, later ones cascade. Summoning
an empty one opens a shell, because the point of the key is a quick terminal.
Summoning it ends WM mode for the same reason `new_pane` does: the next thing
you do is type.
**`alt+s` summons it without the leader** (2026-09-29): a quick shell is the
thing reached for most, and a leader first makes it two chords. It is a global
bind, so outside WM mode it toggles and inside WM mode `alt+s` keeps sending the
focused pane there — the same split `alt+<digit>` has between going to a
workspace and sending a pane to one.
**A click on none of its panes hides it** (2026-10-02), the way a click outside
a dropdown closes it. While it is shown only its panes take clicks, so a press
beside them used to do nothing at all, and getting rid of it meant reaching for
the key. The press is spent on hiding and clicks nothing underneath: the panes
there were out of reach a moment ago, and a click that both dismisses and acts
would act on a pane you were not looking at. The bar is not "off" it: a click
there still does what the bar does.

### Sessions swap in and out

A session is a set of workspaces with its own current one. The shown session's
set lives in the window manager's ordinary fields, and switching swaps it with the
stored copy, so every piece of workspace logic works on "the workspaces" without
knowing sessions exist. Hidden sessions keep running and cost nothing to draw,
like hidden workspaces. A session whose last pane closes ends; if it was the shown
one, the next session with panes is shown first. ranma quits only when no pane is
left anywhere. The scratchpad is one for all sessions: a quick shell should not
depend on which project is shown.

**A session can have its own accent** (2026-09-29, from tuios's session
colours): the focused border, the current workspace and the session name take
it, so kumiko and wayfarer look different at a glance. It is keyed by *name* in
the config (`ranma.session`), since sessions are made by name and die when
empty, and set at run time or by `ranma open --accent` for one that exists. The
WM-mode colour is left alone: it signals where keys go, and a session colour
that could hide it would cost the thing it exists for.

**A workspace moves between sessions whole** (`move_workspace_to_session`, added
2026-09-28). Sessions get created after the work has started — `ranma open
--session ai-projects` makes one while the shells for it already sit in `main` —
so the unit you want to hand over is the workspace, not pane by pane. It is only
bookkeeping: the workspace changes maps and every pane, process and scrollback
stays exactly where it was. The move follows, like `move_to_workspace`, because
you sent it there to work on it. It keeps its number when the other session has
that number free (an empty, unnamed workspace counts as free; a named one is
wanted), else takes the lowest free one. Moving a workspace to *another server*
is a different thing entirely — a live PTY and its grid would have to change
processes — and is not planned.

### Clearing a workspace's name from a plugin (2026-11-02)

A named workspace is kept while empty, because a name you typed says the
workspace is wanted. A name a plugin gave says no such thing: the
workspace-naming config names a workspace after the agent in it, and once the
agent's pane closes the name is stale and the empty workspace should go.
`rename_workspace` cannot undo it — it names only the current workspace, and
with no name it asks rather than clears — so `unname_workspace [n]` clears any
workspace's name by number (`hide_workspace [n]`'s shape) and tidies, letting
an empty one off screen go at once. Whether a name is the plugin's to clear is
the plugin's business; ranma keeps no record of who named what.

### One picker for switching, renaming and help

The pane switcher, the session switcher, the rename prompt and help are one
component: a query line over a fuzzy-filtered list. Creating a session is typing a
name that does not exist, the way `tmux new -A` and most fuzzy finders do it, rather
than a separate dialog. **Help is a palette**: it lists every bind by key and
action, filterable by either, and `Enter` runs the selected one, so it answers
"what was the key for…" and "just do the thing" with the same window.

**Help and the command palette are one picker with two modes** (2026-09-28),
and the mode is the query's first character: `?` is the keys, `:` is every
action — bound or not — and a typed command line with its argument. Typing the
other prefix switches without closing anything; `leader ?` and `leader :` only
choose which one is already typed. `>` is an alias of `:`, for hands trained on
other palettes; a third prefix meaning something else would make you remember
which "run a command" takes what. In command mode only the first word filters
the list, and once an argument is typed the line itself heads the list, parsed
exactly as a bind is: `run: …` if it parses, the parser's own error if not, so
a typo is visible before Enter instead of failing silently after. An action
that needs an argument completes into the query on Enter (and any one on Tab)
rather than running bare into an error. The actions listed come from
`action::CATALOGUE`, which a test holds against the parser and the default
binds. Servers are not a palette mode but a switcher of their own (below):
a palette prefix lists things to run, and a server is a place to go.

**An action's argument is offered as it is typed** (2026-12-18, c546), as a
user command's `complete` values already were. The owner asked for it: a
palette that knows `profile` takes a profile name and still makes you
remember which ones you have is half a palette. Two kinds of value, gathered
once as the palette opens so typing never asks anything: **what ranma has**
(profiles, toolbars, sessions, workspaces with their names, layouts, user
modes, modules, and servers by their sockets' names, not asked how they are,
which would wait on every one), and **the words the catalogue hint names**
(`<left|right|...>`, `[on|off|toggle]`), read from the hint so a new action
gets them by writing its hint, and held by a test to parse as offered. They
head the list, above the line as typed, because a value is usually what
Enter should run, **except when the argument typed is a value already**:
then the line runs first, so `:profile mobile` cannot run `mobile_nested`
because it starts the same. When nothing matches the line heads the list as
before, so a typo still says what is wrong before Enter. Tab puts a value in
the line rather than running it, which is how a two-word argument is built
(`toolbar touch`, then `off`).

**`!` after the `:` is a shell command** (2026-12-31, c585), asked for by the
owner and spelled as vim spells it. It is not the third prefix refused above:
it is typed inside command mode, `:exec` already took a shell line there, and
nobody has to choose between two ways to run an action. What it adds over
`:exec` is where the command goes. `exec` opens a tile that closes with its
program, which is right for `exec htop` and useless for `git status`, whose
output is gone before it is read. So `:!` runs in a float (no tile is resized
for a command that takes a second), gives focus back when it closes, and
**always stays when the command ends**, with `remain_on_exit`'s own line and
keys: a second way to dismiss a finished pane would be one more thing to
know. `:!` alone opens a shell in the float, and that one closes on `exit`,
having nothing left to show. It runs through the same shell as `exec`, not
`bash` by name: the line should mean what it means at your prompt. While it is
typed the list is the one line, since filtering actions by a shell command
finds nothing, and the box keeps its size.

A switcher
**opens on where you are**, marked `●` and bold: the session switcher selects the
shown session so the arrows move from it, and the pane switcher marks the focused
pane but still starts at the top, since the pane you want is another one.
Moving a workspace starts on the first session that is not the current one.

**Page Up/Down and Home/End move the list** (2026-10-12), in pickers, plugin
screens and the settings panel alike. A page is the rows the list showed
last, less one, so the row you were on stays in view, as `less` does. Home
and End go to the first and last item rather than along the query: the query
line had no cursor to move then (typing appended, Backspace took the last
character), so they had nothing to do there. They stayed the list's when the
query got a caret (below). On a plugin screen the four are
ranma's, like `↑↓`, and a plugin binding one is an error; none could fire
before, since screens did not name them.

### Text fields have a caret (2026-12-08)

Every line ranma takes typing into was append-only until card c487: the
picker's query and prompts, a value typed in the settings panel, the settings
and screen filters, a screen's `s:ask` line, copy mode's search. Fixing a
typo in the middle of a URL meant deleting back to it. They now share one
editor, `lineedit::LineEdit`, so a key means the same in all of them:

- **readline's keys**, the ones a shell taught the fingers: `←→`, `home`
  `end` and `ctrl+a` `ctrl+e`, words with `alt+b` `alt+f` (and `ctrl+←→`,
  `alt+←→`, which terminals send for them), `backspace` `delete`, `ctrl+w`,
  `alt+backspace`, `ctrl+u` `ctrl+k`. Two word rules, as readline has:
  motion and `alt+backspace` stop at letters and digits (so `/` and `.` in a
  URL are stops), `ctrl+w` goes back to whitespace (so a URL goes whole).
  Nothing more (no kill ring, no `ctrl+y`, no `ctrl+t`): a field is a line,
  not a shell.
- **The caret is counted in characters and stops between graphemes**
  (`unicode-segmentation`, already in the tree under ratatui), so a letter
  with a combining accent or a ZWJ emoji is one step and one delete. It is
  drawn in cells: a wide character takes two.
- **A long line scrolls only as far as the caret needs**: the field keeps
  where it was scrolled (a `Cell` beside the text, since drawing has `&self`)
  and moves the view when the caret leaves it, rather than pinning the caret
  to an edge. The picker's view is pure, so it gets the scroll in its `Spec`
  and hands the new one back in `Placed`, and the renderer keeps it.
- **A key the place already used keeps its meaning; the editor gets the
  rest.** Each place decides its own keys first, then hands the key to
  `lineedit::command`. So a list picker's `home` `end` stay the list's, and
  `ctrl+k` stays up (beside `ctrl+p`); a prompt has no list, so there they
  edit. The settings filter's `←→` still step the selected value and its
  `home` `end` the list, leaving `ctrl+a` `ctrl+e` and `alt+b` `alt+f` to
  move its caret; a screen filter's `home` `end` stay the list's. On an
  `s:ask` line, a key the ask names answers it, before the line can take it
  (an ask naming `ctrl+e` is the example the code always gave); typing,
  `backspace` and `ctrl+u`, which the line had before, stay the line's
  whatever the ask names, as they did. The palette's caret never goes left of
  its `:` or `?`, but `backspace` right after the prefix still deletes it,
  since that is how the mode was always changed.
- **A paste goes in at the caret, first line only**, everywhere there is a
  line: the settings filter, a screen's filter and ask line and copy mode's
  search dropped pastes before. Control characters are never inserted.
- The settings panel's grid holds one character per cell, so a combining
  mark is not drawn there (the picker's canvas drops them too); the caret
  still steps over it.

### The picker, redrawn (2026-10-12)

Designed from `doc/briefs/done/PICKER.md`; the handoff is
`doc/handoffs/PICKER_MOCK.txt`, laid out by `doc/handoffs/PICKER_mock.py`,
and `src/pickerview_tests.rs` holds the drawing to it cell for cell, roles
included. The picker looked like a list with a loud bar on it: the selected
row was a full-width slab of `picker_selected_bg`, the border was the
WM-mode colour, the query a bare `>`, and a right-aligned path pulled the
eye from the name beside it. Now:

- **The selection is a tint and a bar**: `▌` in `picker_accent`, the row on
  `picker_cursor_bg` (the selection colour 22% into the ground), the label
  bold. Where you are is a `●` in its own column.
- **The query row reads as an input**: a prompt glyph (`›`, or the
  palette's `?` / `:`), a placeholder, `matches/all` on the right, and a rule
  under it with the border's joints. The palette's title is its two modes,
  the active one in the accent.
- **Columns are a table**: the detail starts after the widest label, cut
  first (from the middle for paths), the label last. Help puts the key
  right-aligned against the action, as the which-key hint does; the command
  palette puts the bound key right, as menus put shortcuts.
- **The box is sized at open** from every item (44-88 wide, at most 16 rows
  and two thirds of the screen), a third of the way down the area above the
  bar, and typing never resizes it. A thumb on the right border says where
  a long list is.
- **The keys you could not guess are on the bottom border** (`^R rename`,
  `^X kill`, `tab completes`), and the hints that used to be in titles and
  messages in parentheses moved there.
- **Seven colour roles and four styles, all optional**, each following an
  older role, so every theme written before draws it unedited.

The drawing is `pickerview`, pure: a `Spec` of rows in, a canvas of roles
out. `app::pickerspec` builds the spec from the picker, taking apart what
the items carry for matching (a help row's label is its key and action in
one string), so neither matching nor the keys changed.

Where it departs from the handoff, and why:

- The move-workspace picker has no `^R rename` in its footer: Ctrl+R renames
  only in the session switcher, in the code as it is.
- The count is real items only. The mock counted the `run` row in one state
  (`7/118`) and not the `+ new session` row in another (`1/5`); a typed line
  is not a match.
- A user command (`ranma.command`) has no bound key but has a description:
  it goes after the argument hint, dim, where the key column would be empty.
- Menus (the right-click pane and workspace menus) are the `key` variation,
  still open at the pointer, and are as narrow as their entries rather than
  44 wide: a launcher's width on a right-click menu covers what was clicked.
  The mock does not draw them.
- The questions keep their wording; only the answers moved to the footer.
  The restore question's are `↵ restore and run · w restore · esc not now`.

Not done yet, as the handoff itself marks them later steps: matched letters
in a `picker_match` role (it needs `fuzzy_score` to return positions), and a
preview beside the pane and layout switchers on wide screens. The touch
sheet is unchanged on purpose: big faces and the full slab suit a thumb.

### A theme picker that shows each theme (2026-10-12)

`choose_theme` (`leader y t`) lists every theme and shows each one as
the selection reaches it: choosing a theme by its name alone is choosing
blind, and the settings panel's `theme` row cycles through them one key
press at a time, with everything else on the panel in the way. Decided:

- **Shown, not saved, until Enter.** Moving loads the theme the way the
  configuration does (the file, `settings.toml`'s `[theme]` over it) and
  puts it in force; `Esc`, a click outside, or anything else that closes the
  picker puts the one it opened on back. Enter writes `theme` to
  `settings.toml`, as the settings panel would, so it survives a restart and
  wins over `init.lua`'s `ranma.set { theme = ... }`, as every panel setting
  does.
- **A broken theme is listed with its error**, not hidden: it is a file you
  have, and the error is the useful thing to know about it. It is never
  shown or chosen.
- The picker is the plain list variation, so it looks like every other.

### Copy mode is alacritty's vi mode

alacritty_terminal already has a vi cursor independent of the program's, the
motions, selections that follow the cursor, and a regex search over the whole
grid. Copy mode is a keymap over those and nothing more, except the search
(below). Search is incremental
from where it started (editing the query refines the match instead of walking
away from it), goes backward by default because history is above, and matches
are computed for the visible rows only, capped, so a pathological regex cannot
stall a keypress. Copies leave through OSC 52 to the host terminal, which owns
the clipboard, and programs' own OSC 52 writes are passed through the same way.
Reads are refused. Two exceptions set a clipboard directly as well: WSL's
Windows clipboard, and, with the terminal on this machine, this machine's
(both below).

**Search is ranma's, one line at a time (2026-10-30).** alacritty's search
runs a lazy DFA over the grid as a single stream. It cannot anchor: once `^`
can no longer match, which is one cell into the search, the DFA is dead and the
whole search ends, so `^x` matched only on the first line read; every row runs
to the last column in blanks, so `$` matched only text that filled its row; and
it starts a fresh text after each match, so `^a` found every `a` of `aaa`.
Searching the scrollback for a line by its start and end, the reason to search
at all, found nothing. `linesearch` hands the `regex` crate one logical line at
a time (wrapped rows joined, trailing blanks dropped) and maps the match's
bytes back to cells. It is the syntax alacritty's DFA was built from
(`regex-syntax`), so no pattern changes meaning except to work, and alacritty's
smart case is kept. A match never crossed a line before either. The `regex`
crate runs in linear time, so the cap on visible matches is the only bound a
keypress needs. Copy mode, `pane:search` and `pane:watch` all use it; vi
motions, selections and the rest of copy mode stay alacritty's.

**Under WSL, copies are also set on Windows' clipboard (2026-10-28, c398).**
On the work machine (WezTerm on Windows, a WSL ranma, `ssh pc`, the PC's
ranma) a mouse copy was said, kept in `choose_buffer` by both ranmas, and
still sometimes never reached the clipboard: lost after the WSL ranma wrote
it. Between `wsl.exe` and a Windows terminal sits ConPTY, which reads the
output stream and writes it out again, and the terminal's own clipboard write
fails without a word while another program (clipboard history, a password
manager, RDP) holds the clipboard open. Neither is ranma's to fix, and both
are out of reach of OSC 52. But a WSL ranma can start Windows programs
(`wslinterop`, already used by `paste_image`), so `set_host_clipboard` also
hands every copy to `winclip`: one thread running `powershell.exe` with
`Clipboard.SetDataObject` and .NET's own retry against a busy clipboard. The
text goes in as UTF-8 bytes on stdin, from an owner-only file unlinked
before it is written, so no code page garbles Japanese and no command line or
leftover file carries a password. One thread, newest copy wins: two copies
land in the order made, and a burst waits on one PowerShell, not ten. OSC 52
still goes out, for every terminal that is not Windows'. Not for a terminal
attached over ssh (`client_remote`): its clipboard is elsewhere, and setting
the Windows one would overwrite what the person at that machine copied.
`windows_clipboard = false` turns it off. Text only, line breaks kept as
copied (the same bytes OSC 52 carries).

**With the terminal on this machine, copies also set its clipboard
(2026-12-07, c510).** A Reddit report: select text, Ctrl+Shift+C, ranma says
copied, nothing is. Two things were wrong at once. OSC 52 is the only way out
and nothing answers it, so the toast is said blind, and a whole family of
terminals drops it without a word: VTE (GNOME Terminal, Ptyxis, Tilix,
Terminator) never implemented clipboard writes, xterm refuses them by default,
an outer tmux without `set-clipboard`. And Ctrl+Shift+C is the terminal's own
copy of the terminal's own selection, which is empty, since ranma draws its
highlight in the cells. "ranma never touches a clipboard" held only because the
terminals in use were kitty and WezTerm. So `set_host_clipboard` now also hands
every copy to `sysclip`, the same newest-wins writer thread as `winclip`,
running the platform's tool: `wl-copy` (typed as text, since it otherwise
guesses from the content), `xclip` then `xsel` on X11 (also under Wayland's
Xwayland when `wl-copy` is missing), `pbcopy` on macOS. The display comes from
the server's environment, as `paste_image`'s does. Not across ssh
(`client_remote`): the clipboard there is the far machine's, and a far tool
would set the wrong one, or the far person's. Not under WSL, which is
`winclip`'s. The tool forks a server that holds the clipboard and inherits the
descriptors, so its output goes to files, never pipes, or the copy would wait on
the next one. OSC 52 still goes out first, for every terminal across ssh and for
a clipboard manager that watches the terminal. No tool installed is said once,
in `ranma health`'s `copies` line, never a toast per copy: a terminal that takes
OSC 52 needs no tool, and warning its user at every copy would be noise.
`system_clipboard = false` turns it off. The terminal still cannot say whether
it took an OSC 52 copy, so where no tool runs, "copied" still means "sent".

**Copy mode's keys are binds** (2026-11-04, card c426). Every key in ranma
was rebindable but copy mode's, a fixed `match` in `app/copy.rs`. Its
commands are actions now (`copy_move <motion>`, `copy_page`, `copy_select`,
`copy_yank`, `copy_search`, `copy_next`, `copy_prev`, `copy_exit`), so help
and the palette list them, and its keys are binds in a table of their own:
`ranma.bind(key, action, { mode = "copy" })`, with the old keys as the
defaults in `assets/init.lua`. Decided with it:

- **A table of its own**, not WM mode's: `y` copies in copy mode and does
  whatever WM mode says outside it. `unbind_all()` leaves copy mode alone,
  and `unbind_all({ mode = "copy" })` empties it, to start from nothing (an
  emacs-style set, say).
- **One key each**: no folders, no `global`, no `group`. Copy mode is a
  short-lived mode of motions; a folder in it would be a mode inside a mode.
- **The search prompt stays fixed**: Enter, Esc and the line editor's keys
  ("Text fields have a caret") edit a line, which is not a set of commands.
- **Outside copy mode, a copy action enters it first**, so `copy_search
  backward` bound in WM mode is a reverse search from where you are.
- `mode = "copy"` is the only mode a bind names: a mode of your own takes
  its keys in `ranma.mode`, as before.

### Links are hints, not clicks

Picking a link from the keyboard (2026-09-29, from tuios's clickable links and
kitty's hints): `hints` labels every link on the focused pane's screen, and
typing a label copies it, or in capitals opens it. Not clicks, because the
mouse in a pane belongs to the program when it asks for it, and a modifier to
take it back is one more thing to remember. Links are found in the visible
rows only, so the cost is the screen's, never the scrollback's: URLs by a
scanner with no regex (a scheme at a word start, up to whitespace, minus the
sentence's punctuation and a bracket it did not open), wrapped rows joined,
and OSC 8 links, which alacritty_terminal keeps on the cells. **Copying is the
default** because a ranma server may run on another machine: `xdg-open` there
opens the link on a screen nobody is looking at, so from a client that came
over SSH opening copies instead and says so.

### `send -e` presses Enter as its own key (2026-10-09)

`ranma send -e TEXT` used to append `\r` to the text and write both at once.
A shell does not care, but Claude Code guesses pastes from timing: text and
Enter in one burst read as a paste, the Enter stays inside it, and the line
sits in the prompt unsubmitted. That is how `ai send`'s nudges to idle agents
waited for a person to press Enter. Now the text goes first and Enter follows
50 ms later as a key (`--keys enter`), encoded for the pane's modes like any
other; with `--paste` the Enter comes after the paste ends, never inside it.
Checked against a live Claude Code in a private server: the old form left the
line in the prompt, the new one submits it. The gap is in the client, not the
server, so the server never sleeps. A newline *inside* the text is still
written with it, since splitting text at every newline would change what
multi-line `send` means to a shell.

### More from tmux, in order (2026-10-08)

Milestone 12 takes the rest of what a tmux user reaches for daily and ranma
did not have, one feature at a time, each a card on the board in the order
built: pane numbers, the last workspace and pane, activity and silence marks,
panes that stay when their program ends, paste buffers, scrollbars, logging a
pane, and ASCII-art backgrounds (which tmux does not have; asked for along the
way). Animations were asked for in the same breath and stay out ("Rendering
rules"): tmux has none either, and what looks like it in someone's tmux is
their terminal emulator's (a shader, a cursor trail), drawn outside the grid.

**Pane numbers are tmux's `display-panes`** (`display_panes`): a number over
every pane of the active layer, typed to focus that pane. Drawn large, as
tmux does, in a five-row font of filled cells (spaces on a background, so
no font needs a glyph), two cells per block so a digit looks square; one
cell per block in a narrow pane, and a plain pill in one too short for five
rows. Numbers are as wide as the largest (`01`-`12`), so none starts another
and the second digit never waits on a timer. Numbered in drawing order, not
by `{index}`: the scratchpad's floats have indices of their own that would
repeat the workspace's. Any other key, a click, or focus moving another way
puts them away, and the key is swallowed: it was typed at the numbers. On
`i` since 2026-10-09 (see "Every action has a key").

**The last workspace and the last pane are read off what changed**, not
recorded by the actions that move focus: the state observer that fires
`focus_change` and `workspace_change` notes the workspace shown before (per
session, so switching sessions is neither) and, per workspace and for the
scratchpad, the pane focused before. A click, a hook, a switcher and a key
all count, and a new way of moving focus cannot forget to. They are spelled
as targets of what already exists, `workspace last` and `focus last`, so
`move_to_workspace last` comes free. Kept across `ranma upgrade`; not in
the snapshot, which is about bringing a layout back, not where you were.

**Activity and silence cost what a hidden pane already costs.** A pane out
of sight wakes the loop once and then not again until it is drawn (see
"Rendering rules"), and once is all `monitor_activity` needs: the workspace
is marked on that wakeup and stays marked until shown. It is a setting, not
tmux's per-window option, because the question it answers ("where did
something happen") is about the whole bar. It has a colour of its own,
`ws_activity`, optional and falling back to `bar_accent`, so a theme
rendered from a palette needs nothing new; a ranma inside reports it, and
an older one reading the report ignores the field. Silence is the opposite
question, about one pane: `monitor_silence` watches the focused one and,
when it has printed and then stays quiet, says so with a toast and marks its
workspace urgent like a bell, since it is an alert and not news. Knowing a
hidden pane is *still* printing needs a wakeup per second, so a watched
pane printing out of sight is re-armed at most once a second (the same
`IDLE_REARM` the `pane_idle` hook uses), and only while it prints. Nothing
is drawn on the watched pane's border: the toggle answers in the bar, and a
border mark would compete with the sync mark and the badges for one row.

**A pane can stay when its program ends** (`remain_on_exit`, tmux's option,
with its `failed` value: a build that broke keeps its errors on screen, a
shell left with `exit` still closes). The decision is taken at the pane's
`Exit`, not its `ChildExit`: alacritty's event loop sends the status, then
reads once more without blocking (`drain_on_exit`, now on for every pane),
then says it is done, so the pane stays with the program's last lines on it
instead of losing whatever was still in the PTY. How it ended is written into
the emulator, not the PTY, which nobody reads any more. Enter and `q` in such
a pane restart and close it, since there is no program for keys to reach;
`respawn_pane` restarts it from anywhere, and refuses a pane still running,
unlike tmux's `respawn-pane -k`: a key that kills what is running is one slip
away from losing it. A pane remembers the command it was started with and
where, because `/proc/<pid>/cwd` is gone with the process. `ranma wait`
hears the end of the program when it happens, which is what a script waits
for. A server taking a new build closes these panes first: their PTY was
dropped with the event loop, and there is nothing to hand over.

**Paste buffers are every copy, and live only in memory.** tmux keeps its
own buffers beside the system clipboard; ranma has one place copies go
(`set_host_clipboard`, which writes OSC 52 to the terminal), so remembering
there makes every copy a buffer without each way of copying having to:
copy mode, hints, `ranma.copy`, a program's OSC 52. The last 50, an earlier
copy of the same text moved up rather than kept twice. Not in the snapshot
and not in the upgrade handover: a clipboard holds passwords, and a history
of copies is not worth a file, or a pipe, that could leak one. Pasting goes
the way a terminal paste goes, bracketed when the program asked, and to the
marked panes when typing would. `choose_buffer` is the picker; its entries
run `paste_buffer N`, so the picker is one more list of commands, as the
layouts picker is.

**A pane says it passes the clipboard on.** alacritty_terminal answers DA1
as a VT102 (`ESC [ ? 6 c`), listing nothing; nvim reads that answer to
decide whether to use OSC 52 for its clipboard and, finding no 52, has no
clipboard at all over SSH, though ranma would carry its copies out. So
ranma rewrites that one reply to `ESC [ ? 62 ; 22 ; 52 c` (VT220, ANSI
colour, clipboard) on its way back to the program (`pane::pty_reply`).
Rewriting the reply rather than answering DA1 itself keeps
alacritty_terminal the one place queries are answered. XTGETTCAP, the
other way nvim asks, stays unanswered. A nested ranma reads the longer
reply as it read the short one.

**A scrollbar is the border, thickened** (`panes.scrollbar`, tmux 3.6's
`pane-scrollbars`). tmux gives the scrollbar a column of its own; ranma
already has one beside every pane, the right border, so the thumb is drawn
over it in the heavy line and the border's colour, and a pane loses no width
to it. Its default is `scrolled`, tmux's `modal`: shown only while the view
is off the bottom, which is when the question "where am I" is asked, so a
theme from before looks exactly as it did until you scroll. The thumb is at
least a cell and touches the top only at the top. It costs a lock of the
pane's grid per frame the pane is drawn, as the cursor already does, and
nothing while idle.

**Logging a pane never slows it** (`pipe_pane`, tmux's `pipe-pane`). The
copy is taken where the OSC scanner already looks at every read, before the
emulator, so it is the program's bytes as written. The reader hands each
read to a bounded queue with `try_send` and goes on: a sink that falls
behind (a slow disk, a command that stopped reading) loses output, and a
sink that is gone is dropped, but the pane is never held up for either. A
thread per sink writes. Bare, it logs to a file under the state directory,
because the common wish is "keep this", and a command line is there for
the rest (`grep`, `tee`, a remote). The sink belongs to the pane, not its
process, so `respawn_pane` keeps it; a server's upgrade does not carry it,
since the thread writing is gone with the old process, and saying so is
better than a log that silently stops.

**Backgrounds are text, drawn under everything** (the theme's
`[background]`; tmux has none, it was asked for). A terminal cannot show a
picture behind its cells without a graphics protocol, but it can show
cells, and text art is cells: plain, or coloured as `chafa` turns an image
into. The file is parsed once when the theme loads, SGR only (colours and
attributes; anything else, a cursor move above all, is dropped so the file
cannot draw outside its place), into cells that drawing only copies. It
covers the workspace before its outer gaps, under the splash and the
panes, so it shows where nothing else is: the gaps, an empty workspace,
around floats. Blank cells of the art are left alone, so the terminal's
ground (or `background_bg`) shows through them. Over an empty workspace
the splash drops its logo, since the art is the picture now, and keeps its
keys at the bottom where they cover least. Tiles are cleared before they
draw when there is a background: a pane writes every cell but patches its
attributes, and a bold cell of art under it would otherwise leak into the
program's text. A name is looked up beside the themes, in `backgrounds/`,
then among three small built-in patterns; a theme naming art that is not
there is refused at load, as an unknown key is. The cost is the art's
cells copied on frames that are drawn anyway; idle stays at zero.

**Several backgrounds are dealt out, not rotated by the core** (card c523).
`background.art` takes a list, and `pick` says how it is shared: by
workspace number (the default, so the same workspace always has the same
picture), one drawn at random for all, or the list shuffled and dealt so
each workspace has its own. `[background.workspaces]` names a workspace's
own over the list. The random draws come from one seed, made at start and
again by `background_shuffle`, and kept across reloads: a theme reload
comes from every settings edit and every matugen render, and the picture
changing under each of those would be noise, not variety. There is no
`rotate` interval in the theme: a timer is what `ranma.every` already is,
and one line of `init.lua` running the action is a rotation, with whatever
condition the user wants around it. Every art named is read once at load,
however many workspaces show it, so a typo in the list is refused at load as
a single name is, and switching workspaces reads nothing.

### A click with a modifier is a plugin's (2026-10-09)

The `click` hook hears presses with Ctrl or Alt in a pane's text, and while
one exists those presses go no further. Plain clicks stay what they were
(focus, selection, the program's mouse), so nothing a user does today
changes; a modifier is the cheap, conventional way to say "this click is for
the terminal, not the program" (Ctrl+click opens a link in most terminals).
Consuming it is the point: a program that also acted on the click (nvim
placing its cursor) would fight the plugin. Shift is left out because the
host terminal keeps Shift+click for its own selection, past the mouse
capture, so it never reaches ranma. Opening paths is the dotfiles' `openpath`
plugin, not the core: what "open" means (an editor, a file manager,
`xdg-open`) is a person's.

### Modes and commands of the user's (2026-10-09)

**A user mode is WM mode with another key table**, not a third kind of mode:
everything WM mode means (keys are ranma's, unbound keys are swallowed,
the which-key hint, the bar's chip, stickiness, `exit` per bind) carries
over, and only the table changes. Esc and Enter leave it even unbound,
because a mode with no way out is a trap; the leader returns to WM mode's
own keys rather than sending itself on, since in a user mode the leader
reads as "back to the usual". The outer leader, likewise, opens WM mode
as it does outside it (2026-10-13), rather than reading as WM mode's "pressed
twice", which sends it to the program and drops the mode. `on_enter` and `on_exit` run on every way in
and out, including a click or a hook that changes mode, because they hang
off `set_mode`, not off keys. A bind naming a mode no `ranma.mode` declares
is refused at load, as an unknown action is; the check waits for the end of
the file, since a bind may come before its mode.

**A user mode lets the global binds through** (2026-10-13): a key its
table does not bind runs the global bind for it, and the mode stays. A mode
is keys added over typing (a NORMAL that sends hjkl as arrows, a resize
mode), and losing alt+arrows or alt+digits inside it made it a place to
leave rather than a layer. Its own binds win, Esc, Enter and the leader
keep their meaning, and plain WM mode still swallows what it does not bind,
since it gives some of those chords meanings of its own (alt+digit moves the
pane there).

**A user mode keeps the mouse of plain mode** (2026-10-13): a mode is a
key table, not the mouse. In it a press in a pane's text selects (or reaches
a program that uses the mouse), `mouse = "hover"` focuses, and a right press
opens the pane menu, as outside WM mode. Plain WM mode's grab-a-float-
anywhere stays plain WM mode's. Routed the other way, vi.lua's NORMAL, where
a pane rests most of the time, had no selection and no hover focus at all.
Borders, the bar and toasts were the same in every mode already. **The
focused pane's cursor stays shown in a user mode** for the same reason: its
keys are typed into the pane (hjkl as arrows), and moving a cursor that
cannot be seen is guesswork. Plain WM mode still hides it, since its keys
are ranma's.

**The hint may stand elsewhere** (`wm_mode.hint_at`, 2026-10-13): on the
bar by the mode chip is still the default, since that is where the eye goes
on pressing the leader, but a corner or the centre of the panes' space suits
a mode used for long stretches, where a panel over the bar's left end hides
the workspaces being moved between. A user mode may set its own, falling
back to the setting, the way its `hint` does.

**A user mode may set its own which-key pause** (`hint`, 2026-10-13),
because the hint is for keys not yet learned, and a small mode is learned
long before WM mode's whole table is: turning it off for one should not
take it from the other. Left out it follows `wm_mode.hint`, so a mode
says nothing new unless asked. **A nested ranma reports a user mode's
label** beside `mode = "wm"` (`mode_label`, an optional field rather than
a new protocol version): an outer that knows it shows the label, and an
older one shows WM, as before, since the mode is still WM mode with
another table.

**A user command is a palette entry with a Lua function behind it.** It is
listed with the actions and its `desc`, a typed line naming it is run
rather than parsed as an action (so a mistake in it is the function's to
report), and its `complete` values are offered as its argument is typed:
fetched once as the palette opens, so typing never calls Lua. Commands are
not actions: `ranma.bind` takes a function for that, and an action string
naming a command would make the action grammar depend on what a plugin
declared. A command cannot take a built-in action's name.

### Folders and groups in the which-key hint (2026-10-09)

Designed from `doc/briefs/done/WHICH_KEY_GROUPS.md`; the handoff is
`doc/handoffs/done/WHICH_KEY_FOLDERS.html`, and its panels, generated by the
handoff's own `gen.py`/`wk.py` (in `WHICH_KEY_FOLDERS/`), are
`WHICH_KEY_FOLDERS_MOCK.txt`, which the tests hold the layout to cell for cell.

**Two ideas, two words.** A *group* is where a row is listed: a heading. A
*folder* is a key that opens more keys. They must be separate because a
folder also sits in a group (`i +agents` under `plugins`): with one word,
`{ group = "git" }` could mean either. So `{ folder = NAME }` goes in the
action's place, `group = NAME` is a bind option, and a folder takes `group`
and nothing else.

**A folder is one row in its parent and a whole hint of its own when
opened**: the same panel in the same place, laid out by the same algorithm,
fed the folder's keys instead of the top level. That makes a folder the
cheapest way to keep binds on screen (one row however much is behind it),
and its contents never compete with the top level for room. The 80×24 ladder
is unchanged: user groups sit after `workspaces`, so they are dropped after
sessions, history and ranma and before the core three; at 80×24 that names
them first in the frame. The row reads `+name` in `bar_accent`, not bold: a
heading you can open, and the `+` still says "more" in a monochrome theme.
No new theme key.

**A folder is a prefix, not a place.** A bind inside fires and closes it,
back to WM mode's top level; a folder that stayed open would be a mode, and
ranma has those. Its key is a real bind, opening it whether the hint shows
or not; a folder opened with the hint up replaces it at once, and otherwise
waits for the usual first pause, so fast typing never draws a panel.
Backspace goes up one level and so cannot be bound inside one.

**Keys inside folders are resolved when the configuration has loaded**, as
mode names are: `"g s"` may come before `ranma.bind("g", { folder = ... })`.
A leading key that is not a folder by then is an error naming it. In
`config::Bind`, a folder is `BindAction::Folder` holding its own table, so
lookups walk a path of chords (`config::folder_binds`); the app keeps the
open path beside the mode and clears it on every mode change.

**Where it departs from the handoff**

- *A folder emptied by a failed plugin is kept, not refused.* The handoff
  makes an empty folder a load error and shows a run-time-emptied one dim.
  Binds only change while the configuration loads, so "run time" here is a
  plugin that failed and was dropped whole, taking the folder's keys with it.
  Refusing the whole configuration over that would let one broken plugin
  take the terminal down, so: an error when every plugin loaded, the dim row
  and `nothing bound` when one failed.
- *A long breadcrumb is cut to `… › g › b`*, as the handoff's spec says; its
  generator drew `… g › b`, without the separator after the ellipsis.
- *`?` in a folder opens help with the query `ctrl+b g `*, the leader
  included, rather than `g `: help lists every key with its leader, so only
  the full prefix puts the folder's keys first.
- *`desc` names action binds in help too*, not only in the hint, so the two
  agree.

**Not done**: folders in `ranma.mode` tables and global folders (both refused
at load); a folder's own `desc`; nothing reads a folder's keys back to Lua.

### Every action has a key (2026-10-09)

Until folders, an action added after the which-key handoff stayed unbound
"so the hint keeps its designed layout": `settings`, `display_panes`, the
last workspace and pane, the paste buffers, logging, snapping, saved
layouts. Each was a line to uncomment in `init.lua`, so out of the box ranma
could not open its own settings from a key. Folders put the rare ones one
row deep, so the rule went and the defaults were decided as a set:

| Key | Action | Why there |
| --- | --- | --- |
| `p` | `settings` | free; preferences |
| `i` | `display_panes` | free; tmux's is `q`, close here |
| `l`, `;` | `workspace last`, `focus last` | tmux's keys |
| `]` | `paste_buffer` | tmux's key |
| `V` | `choose_buffer` | beside `v` (paste image); tmux's `#` is Shift+3, which moves with the layout, as the digits do |
| `x` | `+pane` folder | arrows snap to a half, `c` the middle, `z` 80%; `a`/`A` sync; `r` respawn, `l` log, `s` watch silence, `m` menu |
| `y` | `+layouts` folder | `s` save, `l` load |

Left unbound: actions that need an argument only the user knows (`exec`,
`attach NAME`, `profile`, `session_accent`, `toolbar`), `send_leader` (the
leader again does it), `latch`, and `move_to_workspace_silent` (Ctrl+digit
reaches ranma only on terminals with the kitty protocol).

**The hint's two sizes decided where rows go.** At 80×24 every shown group
must keep its heading: the panel is at most half the screen, so a group gets
nine rows, and one of ten makes the whole hint fall back to flowed rows. Layout
and panes already had nine each. At 120×35, ranma (now holding `p settings`)
shows only while history stacks under sessions, which allows twelve rows
between them. So:

- *Sync input moved from `a`/`A` to `x a`/`x A`.* It is the one existing bind
  that moved: the panes group needed a slot for the `x` folder, and sync is a
  mode you set up rarely, not a key you press in runs.
- *Snapping lives in `x`*, not a float folder of its own, for the same slot.
- *`;` last pane sits under workspaces*, beside `l`, as tmux's back-and-forth
  pair; sessions could not take it without pushing ranma off at 120×35.
- *`+layouts` is listed under ranma*, the one group with room at 120×35.
- In a strip at 120×30, ranma no longer fits (history grew by `V` and `]`);
  its frame names it.

The fixtures were redrawn by the handoff's own port of the layout
(`WHICH_KEY_FOLDERS/wk.py`, now with `fixtures.py` writing all three files),
which reproduced the old fixtures exactly before its rows were changed. The
Rust hint matches it cell for cell, and
`the_defaults_keep_their_headings_at_80x24` guards the nine-row limit.

**A default folder must be replaceable.** Before this, rebinding `y` to an
action left the defaults' `y s` in a folder that was gone, and load failed:
a user's config rejected, and the shell falling back to a plain one. Now
binding a key to anything but a folder, or unbinding it, drops the keys
recorded behind it so far (`Builder::forget_behind`). A folder bound on the
key keeps them, so "keys before their folder" still works in one file;
`ranma.unbind` first starts it empty.

### Man pages, generated (2026-10-09)

`man ranma` had nothing to find. The pages are now made from what they
describe, never written twice:

- **ranma(1) and ranma-*command*(1)** from the CLI's own definition, through
  `clap_mangen`, so `--help` and the page say the same. ranma(1) adds FILES,
  ENVIRONMENT and SEE ALSO. Writing them found ten arguments with no help
  at all; a test now refuses one.
- **ranma(5) is `doc/CONFIG.md`**, converted by `man::markdown`. A small
  converter of our own rather than pandoc at build time: CONFIG.md uses five
  shapes (headings, paragraphs, flat lists, fences, pipe tables), and a
  build that needs pandoc is one more thing an install can lack. Tables
  become tagged paragraphs, the first cell the tag, middle cells
  `Header: value` and the last the text, because a boxed `tbl` table of
  120-character cells is unreadable at 80 columns.
- **ranma-keys(7)** from the default bind table, grouped and named the way
  the which-key hint does (`whichkey::groups`), folders and the keys outside
  WM mode included. Its notation is the hint's (`M` for shift+m, `←↓↑→`), so
  the page and the screen read alike.

**Committed, not built at install.** `doc/man/` holds the roff, written by
`ranma --dump-man DIR` (a hidden flag), and a test fails when it differs
from what the code would write now, or holds a page no command makes any
more. The cost is a regenerated file in the diff when CONFIG.md changes;
the gain is pages readable from a checkout, and a stale one caught by
`cargo test` instead of found by a reader. The version in a page is the
crate's, not `--version`'s, which carries the commit and would make every
page stale at every commit; the date is left empty for the same reason.

`install.sh` copies them to `share/man` beside the binary's `bin/`
(`~/.cargo/share/man`). man-db searches there for any PATH directory;
mandoc (Arch's `mandoc` package, on the VPS) does not, so the install
indexes the directory with `makewhatis` when it can and, if `man -w ranma`
still finds nothing, prints the line to add: `MANPATH="$HOME/.cargo/share/man:"`.
The trailing colon keeps the system's pages, in both man-db and mandoc.

### A scrolling layout: niri's strip (2026-10-09)

Designed from `doc/briefs/done/SCROLLING_LAYOUT.md`; the handoff is
`doc/handoffs/done/SCROLLING_LAYOUT.html`, and its which-key board is
`SCROLLING_LAYOUT_MOCK.txt`, which the hint's test holds cell for cell.

**Scope: niri's strip, not its workspaces.** Of niri's five ideas, four
are about one workspace and make a placement policy: an endless row of
columns, the view following focus, windows stacked in a column, width
presets. The fifth, vertical workspaces that appear and vanish, renumbers
them, and in ranma a workspace's number is an address: `1`-`0` and
`alt+1`-`0`, `workspace 3` in binds, snapshots restored by number, the
nested bar's reports, the tmux shim. `workspace empty` and `ctrl+←→` cover
its use. So `layout = "scrolling"` is a fifth layout beside dwindle, manual,
master and monocle, and workspaces, the bar, sessions and snapshots are
untouched.

**The tree stays a tree.** A strip is a horizontal row at the root whose
children are columns, each a pane, a vertical stack of panes, or a tabbed
group; `Tree::arrange_strip` keeps that shape the way `arrange_master`
keeps master's, rebuilding from the panes in tree order when the layout is
switched to and only mending what another operation bent afterwards (a row
inside a column becomes columns; a column holding containers is
flattened). **A column's width is its weight in the root row**: up to 1 a
fraction of the screen, above it whole cells, and since no column is
narrower than `scroll_min` (at least 20) the two never meet. Keeping the
width in the weight keeps it with its column through every tree operation
(close, move, swap, a snapshot) with no parallel list to fall out of step;
leaving the strip turns the weights into cells, so the row fits the screen
as weights. Generic inserts (a float tiled again, a pane moved to the
workspace, a program's `split-window`) open a column when the tree is a
strip.

**The view is the only new state**: a left edge in cells on the tree,
not saved (it follows the focused pane on load). `crate::strip` is the
arithmetic, pure and tested against the handoff's numbers: widths rounded
to cells with the floor, the stops `e` walks, where the view goes
(`follow`: the least move, centred, or centred on overflow), and how many
columns lie beyond each edge. It is set after every relayout and after
every event that moved focus, so a click or a hook scrolls as a key does.
Scrolling is a redraw: no program is resized, no timer runs, idle stays at
zero wakeups.

**Showing what is off screen without animation.** A column across an edge
is a *peek*: the frame carries it apart from the views, because a peek is
never focused (focusing it scrolls it whole into view) and so needs none of
what a view supports (the cursor, copy mode, selections, link hints);
keeping it out of `views` keeps every rect-to-cell mapping in the app
unchanged. It is drawn whole into a buffer of its own size by the ordinary
pane drawing and the visible part copied in, dimmed halfway to its ground;
a left peek's title is moved into what shows. The edge is drawn on the
screen's last cell column rather than on an outer gap: with `gaps.outer =
0`, the default, there is no gap, and reserving one would take a column
from every strip. When columns end exactly at the edge there is no peek and
the edge rule replaces the last column's own border.

**Keys.** The existing keys keep their meaning, read along a strip: arrows
focus, `shift` resizes, `ctrl+shift` moves, `alt` opens there. Only what has
no counterpart is new, on keys that were free: `{ }` (niri's `[ ]`, but `[`
is copy mode), `e` (niri's `r` is reload here), `E` its bigger version, `c`.
The hint's rows follow the focused workspace's layout, so outside a strip
the four are left out (the first handoff's fixtures still hold) and in one
`toggle_split`, `swap_master` and `next_layout` are.

**Where it departs from the handoff**

- *`pane_strip` is not cut with `…` on the side away from the focused chip
  at 80 columns*; the bar's usual fitting applies.
- *A strip of one column keeps its width aside* (`Tree::lone_width`), since
  the tree has no row to hold a weight for a single child.
- *Swap master* is left as it is in a strip (it swaps with the first pane);
  the hint leaves it out, as drawn.

**Not done**: the peek of a grouped column draws its active tab without the
tab bar. A layout per workspace, which the handoff names as worth doing next
to it, followed on 2026-10-10 (below).

### A layout per workspace (2026-10-10)

The last item of milestone 13: one strip beside dwindle workspaces. **The
setting stays the setting; a workspace may carry its own.** `Workspace`
gets `layout: Option<Layout>`, and every place that read
`settings.layout` reads `App::layout_of(ws)` instead, which is the
workspace's own or the setting. That is the whole mechanism: `relayout`
already put every tree into its layout's shape (master's stack, the strip,
or out of one) on every change, and now does so per workspace, so a
workspace handed `scrolling` becomes a strip on the spot and one handed
`default` leaves it with its widths as weights, exactly as a change of the
setting did for all of them. The frame, the which-key hint, the bar's
`pane_strip`, the touch strip and the placement of a new pane all ask the
shown workspace, so nothing had to learn a second rule.

**One action, `workspace_layout <layout|default>`**, bare for a picker
(`y w`, in the layouts folder beside save and load), rather than a table
in `init.lua` (`workspace_layouts = { [3] = "scrolling" }`) or a Lua
`workspace` object: a workspace's layout is a thing you decide at the
workspace, like its name (`rename_workspace`), and a hook that wants it
declared runs the action on `workspace_change`. Lua reads the setting
through `ranma.get("layout")` as before; a workspace's own is not exposed
until something needs it.

**Kept where the workspace is kept.** The field is in the snapshot an
upgrade hands over (`serde(default)`, so an older snapshot reads) and in the
restore record (`workspace_layout`, written only when set), which also
saves a strip with `Spec::from_strip` now, as `save_layout` does, so a
restored strip comes back with its columns and widths rather than as a row
of weights that the layout would then rebuild at `scroll_width`.

Not changed: a saved layout with `scroll = true` loaded into a dwindle
workspace still reads its widths as weights rather than turning the
workspace into a strip. Loading a layout arranges panes; it does not
reconfigure the workspace, and making it do so would be a second way to
set what `workspace_layout` sets.

### hako ships with ranma (2026-10-10)

The plugin manager used to arrive through one person's dotfiles: a bootstrap
block at the top of an `init.lua` that `packadd`ed hako if it was there and
cloned it if not. Hand that ranma to someone else and they got the core with
no way to install a plugin but `git clone` into `pack/*/start/`; update the
binary on a second machine of your own and nothing happened either, since the
block lived in a config that machine never got. **So the core brings hako**,
and `plugin_manager = "none"` is the way out, for a manager of your own or
none. Neovim leaves this to the user; ranma does not, because a terminal
window manager is installed on many boxes and read by few hands, and the
default should be the whole thing.

**What the core knows is small** (`crate::hako`): the repository, the
directory (`$XDG_DATA_HOME/ranma/hako/hako.ranma`, the root hako keeps the
other plugins under), the clone command, and the specs to run with when
`init.lua` says nothing: hako itself, then `{ import = "plugins" }`, so a
spec file in `lua/plugins/` is all a plugin takes. Everything else stays
hako's.

**Loading is by `require`, through a searcher, not a path entry.** The
setting is read in `init.lua`, which also holds the `require("hako")` that
would need hako already on the path; so hako's directory is not put on
`package.path` up front. A `package.searchers` entry answers `hako` and
`hako.*` by `packadd`ing the directory the first time, if `plugin_manager` is
still `"hako"` at that moment, and the ordinary path searcher after it finds
the module. Written before the require, `"none"` therefore holds, and a
`require("hako")` under it fails with a message naming the setting rather
than "module not found". A clone already on disk stays there under `"none"`,
unused; deleting it is the user's.

**After `init.lua`, the core finishes what it did not do.** If hako is wanted
and present but `package.loaded.hako` is empty, the default setup runs as a
plugin file is sourced: its own second, dropped whole on an error, listed in
`ranma health` under hako's directory. An `init.lua` that called `setup`
itself is left alone, options and lockfile included. If hako is wanted and
absent, `Config.hako` says `Missing`, and the app clones it once per server
into a sibling `.part-<pid>` directory, moving it into place on success (or
keeping a clone somebody else finished first, such as an older bootstrap
block's), toasting the failure otherwise, and reloading the config when it is
there. One try per server: an offline box hears it once, not on every reload.
Tests load without hako (`load_from`, `load_dir(.., None)`): the machine's own
clone must not load into them, which is why `load` is the one entry that looks
for it.

**Order against the settings panel's file.** hako's default setup runs
before `settings.toml` is applied, so the `hako.*` options it declares exist
by the time that file names them; the file's own `plugin_manager`, if it says
`"none"`, is honoured by reading it first.

### The kitty keyboard protocol, both ways (2026-10-09)

ranma re-encodes every key for the pane it goes to, so the protocol is two
separate questions. **Toward programs**, it is the pane's emulator that
knows what a program pushed (`CSI > flags u`; alacritty_terminal tracks the
stack once `kitty_keyboard` is on in its config) and `input::encode_kitty`
that writes keys for those flags: disambiguation, every key as an escape
code, event types, the shifted key, the text. A program that pushed nothing
gets legacy bytes, byte for byte as before. The flags go into an upgrade's
snapshot like the DEC modes, after the alternate screen, which has a stack
of its own.

**From the terminal**, ranma asks `CSI ? u` with its other startup queries
(before the DA1 that ends them, so it costs no round trip) and, answered,
pushes disambiguation and alternate keys, popped on exit and on a panic.
Disambiguation is the point: Ctrl+I, Tab and the rest arrive apart, for
binds and for programs. Alternate keys is what keeps binds as they were:
without it a shifted key arrives as its base key with Shift (`alt+shift+1`),
with it crossterm reports the symbol (`alt+!`), which is what the defaults
and the "Digits" rule above bind. Event types are not asked for: releases
would have to be threaded through every path that takes a key, for the few
programs that want them. A ranma inside a ranma asks its pane, which is the
outer's emulator, and gets the protocol from it.

### Images in panes (2026-10-09)

**Unicode placeholders, not placements.** The kitty graphics protocol has
two ways to show an image: a placement at the cursor, which the terminal
tracks in pixels outside the text, or a virtual placement shown by
placeholder cells (U+10EEEE, the image id in the foreground colour, row and
column in combining marks). A multiplexer that passes placements through
must translate every cursor position, clip to panes, and redo all of it on
every scroll and layout change; placeholders are cells, so the pane's grid
already does all of that, and so do scrollback, detach and reattach. tmux
users get images the same way. Sixel stays out: it has no cell model to hang
on.

**Direct placements become placeholders on the PTY reader's thread.** A
program that places at the cursor expects the image there, before whatever
it prints next. The UI thread hears of the placement only after the emulator
may have parsed that next output, so the conversion is the reader's: the
scanner stops right after the graphics command (`feed_until_graphics`), the
reader's `Placer` rewrites it into a virtual placement and returns the
placeholder text, and the text is spliced into the read buffer at that byte,
so the emulator parses output, placeholders, output, in order. The size in
cells is the command's `c`/`r`, else the image's pixels (its `s`/`v`, or the
PNG header in its first chunk or file) over the driving terminal's cell size,
which each client measures (TIOCGWINSZ) and sends in its hello. The reader
learns sizes from the transmissions it sees, so nothing is shared with the UI
thread but the cell size.

**A pane reports its size in pixels.** The same cell size goes into each
pane's TIOCGWINSZ and its answer to `CSI 14 t`, as kitty reports its own
window: a program that places images (plain `kitten icat`) asks for the
window's pixels before it draws anything, and gave up on the zero ranma used
to report (tmux's answer, kept from milestone 1 until 2026-11-05, when a
capture of the images panel found plain `icat` refusing). Zero still, while
no terminal has said, and a client with another cell size makes every pane
hear its size again. The same capture found icat's images anonymous
(`a=T` with no `i` and no `I`), which the reader passed on unplaced; it gives
them an id of its own now, from `0xFF000000` up, out of the way of the
small ids programs pick.

**What ranma does is the transmission.** The APC is caught on the PTY path
by the scanner that already finds OSC 133 (alacritty_terminal drops APCs),
and it stays a cheap scan: a graphics command, mostly base64, is taken up
to its ESC in one slice rather than byte by byte, and anything that is not
`G` is skipped. Then `graphics`:

- Ids are per pane on the way in and ranma's on the way out: a pane's
  `(pane, id)` gets a host id (24 bits, so a placeholder's colour holds it
  whole), and the renderer rewrites a placeholder cell's colour to it,
  dropping the high-byte mark. A placeholder naming an image ranma does not
  know is drawn blank, never as whatever the host has under that id.
- The host is told `q=2`: its answers would arrive at ranma as typed keys.
  ranma answers the program instead, OK for what it sent and for queries
  when a terminal attached can show images. That is known by asking each
  terminal once at its start, with the colour queries and before the DA1
  that ends them, so it costs no extra round trip.
- File, temporary-file and shared-memory transmissions are read where the
  program runs and sent as data, because the terminal may be on another
  machine. What kitty refuses to read, ranma refuses.
- **Placeholders are drawn only where they can be shown** (2026-12-22, c560).
  A server answers a program's query for all its terminals, yes when any one
  shows images, but the cells went to every one. With a pane of a kitty desk
  attached to a server over ssh, a ranma that attached from there was told
  yes, for as long as it stayed; its images then came as cells to a WezTerm
  that had said no, which drew missing glyphs under combining marks: slow,
  and its columns went out of step, which left stray characters all over.
  With no terminal attached that shows images the cells are drawn blank; with
  some, each of the others is sent the frame with a blank for each cell.
- What was sent is kept, to the last 32 MiB, and replayed to a terminal
  that attaches: its terminal has none of the images. Only terminals that
  answered the query are sent images at all.

A ranma inside a ranma needs nothing more: the inner one's output to its
terminal is a pane's output to the outer one, which catches it again and
maps the inner's host ids as that pane's ids. Images do not survive an
upgrade's exec (the map is not handed over); placeholders from before draw
blank rather than wrong.

### Window rules match what a terminal knows

A terminal window has no X11 class. What it does know is the command an `exec`
pane started and the title programs set. Command rules apply at open; title rules
apply the first time a title matches, once per pane and rule, because titles change
constantly (the shell sets one per prompt) and a pane that moves every time its
title flickers is worse than no rule.

**And what runs in it** (2026-10-12): `program` (the foreground program),
`cwd` (its directory, `~/` for home) and `host` (where its `ssh` goes, else
the host a ranma inside it reports). ranma already reads these for the bar,
off the draw path, after output or a key and at most every 500 ms; the
rules ride on that read, for panes some such rule has not matched yet, and
cost nothing when no rule uses them. Decided with them:

- **Every matcher a rule gives must match**, so `{ program = "ssh", host =
  "prod*" }` is one condition. A title given beside them is part of it and
  does not fire alone.
- **`command` does not mix with them**: it is matched as the pane opens,
  before anything runs, so a rule with both could never be checked at one
  moment; mixing them is an error saying so.
- **Once per pane and rule**, as title rules: an `ssh` that ends and starts
  again does not move or rename the pane twice.
- **`name` and `badge` are effects**, so a rule can mark a pane rather than
  move it: a production host's pane named and badged in red. A rule's badge
  belongs to the owner `rules`, and stays over a reload, since rules are not
  run again on the panes they matched.
- Grouping a matched pane with another (tabbing it) is left out for now:
  which group it joins needs deciding first.

**A rule's `group` is a named group** (2026-10-13):
`ranma.rule { program = "ssh", group = "servers" }` tabs a matched pane into
the group of that name in its own workspace, and the first pane to match
starts it. A name, rather than "the focused pane" or "the rule's last
match", because it does not depend on where focus happened to be, and two
rules can share one group. Groups stay per workspace: a pane matched in
workspace 3 never pulls one from workspace 1. A floating pane is tiled
before it joins.

### Looks a single pane may override (2026-10-13)

A theme is global; a pane can now be told apart (a production shell in red).
Decided:

- **Everything pane-shaped**: the border (its colours, gradients and style),
  the title (`title_format`, its styles), the ground (`active_bg` /
  `inactive_bg`, behind text a program leaves on the default background) and
  the `[palette]` its programs draw with. Not gaps, which are the layout's,
  and not the bar, which is the screen's.
- **Set by rules and by Lua**: a rule's `style = { ... }` and
  `pane:style { ... }` take the same table. Built that way rather than as
  loose keys beside a rule's matchers (as first written here), so one table
  means the same in both places and a rule's own fields stay its matchers
  and effects. Later wins, key by key (the theme's own table merge): a rule
  applies once as the pane matches, a `pane:style` call after it replaces
  the keys it names. The keys are flat (`border_active`, `title_format`,
  `active_bg`) with `palette` a table.
- **Applied over a copy of the theme as the pane is drawn**, not cached, so
  a theme change (a reload, the theme picker) shows through every key the
  pane does not set.
- **`border_style` is never `none`**: whether panes have borders decides
  their inner area, which is the layout's, so it stays the theme's.
- **Strict names**: the theme's own keys and parsing, so a typo in a rule is
  an error naming it, as in a theme file.
- **Lasts until the pane closes**, and over a config reload, as a rule's
  badge does; an upgrade in place carries it in the handover. A snapshot
  does not: a restored pane is matched by the rules again.
- Under `theme_colors = "outer"`, a pane's own colours still win over the
  outer's: they were asked for about that pane.

### The settings panel says when the profile in use has the last word (2026-12-03)

The owner picked sumi in the settings panel, saw it previewed, saved, and
watched it revert. `settings.toml` did get `theme = "sumi"`, but the profile
in use ran `ranma.set { theme = "sekai" }` in its setup, and a profile's setup
runs after init.lua and `settings.toml` ("A profile's setup is one more
layer"). The order is right: a profile is a whole look, and has the last word.
The bug was that the panel previewed and saved a value it could know would not
take, and even marked it `◆`, "the panel's value wins" (card c485).

The panel now knows what the profile in use sets: its `set`, its `theme` keys
(`theme.base` as the `theme` setting), and what its setup `ranma.set`s,
recorded during the load made for it (`Profile::setup_set`), handed over in
`Layers::profile` when the profile is put in use. An option the profile sets
to something else is marked `▲` (not `◆`, which would be false), its source
line ends with the profile's value as the one in force, and a line above it
says the saved value won't take while that profile is in use. An edit to it is
not previewed, since the preview would show what a save cannot give; saving
still writes it, for when the profile is not in use, and a toast says so.
`choose_theme` does the same on `Enter`. The panel never writes into the
profile's files: they are the owner's code, and the profile is meant to win.

Every edit, of any option, builds the theme again, and so does each theme
`choose_theme` shows. Both layer it as a load does (2026-12-14): the theme
file (in the panel the profile's `theme.base`, if it names one; in the picker
the theme pointed at), settings.toml's `[theme]` and the unsaved edits, then
the profile's `theme` keys (`Layers::with_profile_theme`). They used to stop
before the last, so the first edit of anything moved the owner's bar from the
profile's bottom to the theme's top. `profile main` could not undo it, since
naming the profile already in use does nothing (hooks name it on every event).

### A role the theme lacks is drawn as normal (2026-12-03)

A module's `style` (`"where"`, `"time"`) names a role in the theme's
`[roles]`, and until now a name the theme in use lacked refused the whole
configuration: `style `time` is not a role of theme `sumi``. Choosing sumi
in `choose_theme` wrote `settings.toml`, the reload that followed was
refused, and ranma kept the old configuration with nothing but a status
line to say why. The owner's modules were written for sekai and kiln, which
define `where`, `sys`, `time`, `lit`; sumi defines none of them, and is not
wrong not to.

The owner's decision (card c486): fail gracefully. A role is a reference
into the theme, and themes are meant to be swapped, so a role the theme in
use does not define is drawn as `normal`, and the load says so once (a
toast and the journal) naming the theme, the missing roles and who uses
them. The theme switch goes through. Everywhere a role is named takes the
same path: a module's `style` and `hover_style`, a group's `style` on the
bar and the title row, a title piece's `style` and `hover_style` (which
were never checked at load and drew `unknown style` in urgent), the
`{ text, style }` a `render` returns (also `unknown style` in urgent), and a
toast's `icon_style` (urgent). `choose_theme` says on each theme's row which
roles it would draw as normal, and the settings panel's preview of a theme
draws them as normal as the theme does once chosen.

The check moved from the end of the load to `Config::role_warning`, asked
when a configuration is put in use (a start, a reload, a profile switch
without a reload): the theme is not final until then, since a profile's
setup runs last and may `ranma.set { theme = ... }`, and a profile's own
`theme` keys apply when it is put in use. It names only what the bar and
title row in use show; a module nobody shows is drawn nowhere.

This is a narrow exception to "Config input is parsed strictly", and stays
narrow: an unknown option, a wrong type or a malformed value still refuses
the configuration naming the offender. The difference is whose mistake it
can be. A misspelt key is the config's, and only an error stops it from
silently doing nothing; a role the theme lacks is a fact about the pairing
of a config with a theme, both valid, and refusing it makes a theme switch
impossible without editing the config first. What is lost is that a typo
in a role's name (`stlye` is still caught; `style = "wehre"` is not) no
longer stops the load. It is still said, in the same warning, every load.
The fixed role sets that do not come from the theme (a pane badge's, a
tooltip's, a `ranma.screen` row's: `normal`, `dim`, `accent`, `urgent`) stay
strict: no theme can add to them.

### Nothing in a theme is required (2026-11-05)

A theme is merged over the built-in default, so a key it leaves out is the
default's; sections the default leaves out (`[splash]`, `[picker]`,
`[floating]`, `[tabs]`) fill in their own. The one table with no parent is
one the theme names itself, `[roles.<name>]`, and its `fg` was required:
`[roles.sys]` with only a `bg` failed to load (the owner: "this colors
should all regress to the parent no?"). An audit of every theme struct
found it the only required value. It is optional now (card c469), its
text falling back to what a module's plain text would be where it stands,
and `every_section_empty_loads_and_a_role_needs_no_fg` loads a theme of
every section empty, so a field added without a fallback fails in the
tests and not in someone's theme.

### Title bars a theme can build (2026-11-04)

The question was whether a theme could make a pane's top edge look like a
GUI window's title bar: a filled row, an icon and the title on the left, a
few buttons on the right, thin side edges or none. ranma should not ship
such a look; a theme and an `init.lua` should be able to build one. They
could not, for reasons that were each small: the border was all four edges
or none; one set of six characters served every edge; the title sat in the
border line with no ground of its own; there was one title at one
alignment, with no caps; a click anywhere on the top edge was the move
drag; and nothing let Lua write into the border the way `ranma.module`
writes into the bar.

Proposed the same day, then tested before any code by a design handoff
(`doc/briefs/done/TITLE_BARS.md`, answered in `doc/handoffs/done/TITLE_BARS_MOCK.txt`).
The designer built three looks (Window, Pills, Quiet) with only the
proposed keys and listed what they could not express: twelve findings
(F1-F12), four renames (R1-R4) and four drops (D1-D4). The handoff's
"this handoff's ladder" grids are the reference for narrow panes. What
follows is the decision with the handoff folded in; each finding is cited
where it changed something.

**The row**

- **The title bar is the top edge, one row.** It is not a row taken from
  the pane on top of the border. "The mouse: top border moves, the rest
  resize" already calls the top edge the title bar, and a filled title row
  is that edge drawn differently. So a pane's inner area is the same with
  or without one. Two rows (a title over a toolbar) are not planned, for
  the same reason the bar is one row.
- **Which edges are drawn: `border.edges`** (a list of `top`, `bottom`,
  `left`, `right`; all four by default), with `border.floating_edges` for
  floats (unset, `edges`). It belongs to the theme and is never per pane,
  for the reason `border_style` is never `none` per pane: the edges decide
  the inner area, and the inner area is the layout's. A pane loses a cell
  only for each edge drawn (`Rect::inset_sides`; today `App::border` takes
  one cell off all four sides or none). Strict, as everything is:
  `border.title = "top"` without a top edge is a load error, and so is the
  bottom. `edges = []` is refused too, naming `style = "none"`, which is
  the one way to say it (D2). An edge not drawn has no indicator arrow and
  is no handle. Resizing from it goes to the gap beside it when
  `gaps.inner` leaves one, and to the keys when it does not. With no top
  edge there is no move handle, which is a choice the theme made.
- **Each edge has its own characters** (F4, R2): `[border.chars]` with
  `top = "╭─╮"` (left corner, fill, right corner), `bottom = "╰─╯"`,
  `left = "▏"` and `right = "▕"`, each optional over the style's own.
  Setting any of them is what `custom` means; the old six-character string
  stays as the shorthand for all four, read as before. A fill may be a
  space. There are no separate `top_chars` / `bottom_chars` (D1).
- **The title row can have a ground**: `colors.title_bg_active`,
  `title_bg_inactive` and `title_bg_floating`, with `title_fg_*` for the
  text and the fill. When set, the whole top row is filled. A filled row
  takes no corner characters from `[border.chars]`, since the fill covers
  them (D4). Unset, the row is today's border line.
- **Corners round the row**: `border.title_corner_left` and
  `title_corner_right` (R1; proposed as `title_cap_*`, which reads as caps
  round the title, the reading the designer took first). They take the
  corner cells, drawn in the row's ground over whatever lies behind the
  pane (a gap, the background, another pane's edge), so powerline glyphs
  round the row. They take the corners rather than adding cells, because
  there are no cells outside a pane to add.
- **Or pills on the row**, not a filled row (F6):
  `border.title_ground = "row"` (the default, the whole row) or
  `"pieces"`, where only the pieces have a ground and the edge line shows
  between them. A piece's ground and caps come from its role, as a bar
  module's do (c444's caps per role, which apply to title pieces too), and
  a list inside a `ranma.titlebar` side is one pill, as a group is in the
  bar. So a pill round the title, one round each badge and one round the
  three buttons together need only `title_ground` and the grouping; the
  rest is roles.

**Colours and states**

- **One precedence for edges and title rows** (F3): WM mode (and a latched
  modifier), urgent, synced, zoomed, scrolled back, then focused,
  floating, inactive. The first that applies wins. In WM mode the focused
  pane's edge and row take `mode_bg` / `mode_fg`, because that colour is how
  you know where the next action goes.
- **A state is a ground and its text** (F2, R3), since without side edges
  the row's ground is the only place a state can show:
  `colors.state_urgent` with `state_urgent_fg`, and the same for `synced`,
  `zoomed` and `scrolled`. They colour the edges' lines and the title row's
  ground; `_fg` is the row's text on it. On a state's ground, badges take
  the row's text colour, because an urgent badge in `bar_urgent` on an
  urgent ground vanishes. This is card c437, renamed from its
  `border_urgent`.
- **`state_urgent` never defaults to `mode_bg`** (F3). In the built-in
  theme `mode_bg` and `bar_urgent` are the same colour (`#f38ba8`), so an
  urgent pane would look like the pane in WM mode. Its default is the
  palette's peach (`#fab387`).
- **WM mode on a row with no line** (F10): a focused row whose line is
  blanks and which has no ground is filled with `mode_bg` / `mode_fg`.
  Otherwise the mode colour lands on the title's letters only. This is a
  rule, not a key.
- **A float has its own ground**: `panes.floating_bg` (F5), between
  `active_bg` and `inactive_bg`. A float with no edges on the same ground
  as the tiles under it runs into them on its left, where no shadow falls.
- **A colour may name another colour role** (F9):
  `title_bg_active = "active_bg"`, resolved after the theme's merge, so a
  theme rendered by matugen fills in the old roles and the new keys follow
  them. This holds for every key in `[colors]`. An unknown name or a cycle
  is a load error naming the chain. `theme_colors = "outer"` carries the
  resolved colours, not the names.
- A gradient (`border_*_gradient`) runs over the edge characters, not
  under the title row: a ground changing cell by cell behind text is noise.

**What the row shows**

- **What the row shows is `init.lua`'s, and how it looks is the theme's**,
  the bar's split ("The bar: waybar's shape"). `ranma.titlebar { left = {...},
  center = {...}, right = {...} }` lists pieces by name. Without it, the row
  is exactly today's: `title_format` at `title_align`, the sync mark and the
  badges. With it, the slots decide where things go and `title_align` is
  not read. That is not an error (D3 asked for one): the same theme serves
  configs with and without a titlebar, and switching themes must not make
  a config invalid. `ranma health` says when it is set and unused.
- **Built-in pieces**: `title` (draws the theme's `border.title_format`, so
  the theme keeps its say over the text), `sync` (the `⇉`), `badges`,
  `icon` (c438), `index` (the pane's place in its workspace), and `tabs`.
- **A group's tabs can be its title row** (F1). With a filled row, a group
  drew its tab row over its title row: two rows, against the first rule.
  The `tabs` piece draws, in a grouped pane, the group's tabs where it is
  listed, hides `title` there, and gives the tab row's cell back to the
  pane. In a pane that is not grouped it draws nothing. A config that does
  not list `tabs` keeps today's tab row. Which of the two is used is
  layout, so it is the config's, like the rest of the row.
- **A config adds its own pieces** with
  `ranma.title_piece(name, { render, text, style, hover_style, action,
  on_click, interval, priority })`. `render(pane)` returns a string,
  `{ text, style }` or `nil` (hidden for that pane), and `style` is a role,
  as a module's is.
- **Pane handles grow what pieces need** (F8): `pane:index()`,
  `pane:zoomed()`, `pane:synced()` and `pane:urgent()`. Without them a zoom
  button cannot say "restore" while zoomed, and a title cannot follow the
  bell.
- **Pieces run as state-driven modules do, never in a frame.** A piece is
  run for each pane on screen when that pane's title, program, directory,
  focus, vars, index or state change, when the mode changes, and on a
  resize, and its result is cached per pane. A pane brought on screen runs
  its pieces once. `interval` ticks only while a pane showing the piece is
  on screen (the bar's rule for timed modules). Idle stays at zero wakeups,
  and the smoke test measures that with a `ranma.titlebar` loaded. The time
  budget and the error display are a module's: a failing piece shows its
  error in the `urgent` role where its text would be.
- **The marks a config did not list still show.** If `badges` is not
  listed, the badges come after `title`. If `sync` is not listed, the mark
  goes before it. A plugin's badge, or a warning that you are typing into
  several panes, must not vanish because a config left a name out.
- **A module's text is a format of fields its plugin names** (c515). The
  owner wants everything customizable, text included: bar-extras' net drew
  `↓ 1.2M  ↑ 40K` with two spaces the only way to change was to edit the
  plugin. A plugin's `ranma.module` declares `fields` and a default
  `format`, its `render` returns the values, and a user's `ranma.module`
  with neither render nor exec replaces the format (and the other display
  options), checked at the end of the load so either call may come first.
  The unit is the module, not an id on every fragment of its text: each
  field a user can name is a promise the plugin keeps, and a few per module
  keep the promises few, where ids on every fragment would freeze each
  plugin's internals. A render that returns a key it did not declare is an
  error on the bar, strict as config is. Prose (toasts, help lines, screen
  sentences) is left out: that is translation, a strings table per plugin,
  and needs a design of its own. Title pieces do not take fields yet; they
  could the same way.
- **One owner's badge can be placed by name** (c516): `badge:<owner>`.
  `badges` was one piece because badges came before `ranma.titlebar`, and
  the titlebar wrapped "all badges after the title" whole; nothing argued
  for keeping them together. `badges` now holds the badges not placed by
  name, so the rule above still holds for a plugin installed later.
  Owners are made up at run time (`pane:badge(owner, ...)`), and a config
  is checked when it loads, before any badge is set, so a misspelled owner
  could not be told from one whose plugin has not badged yet. A plugin
  therefore declares its owners while loading (`ranma.badge_owner`), as it
  declares its options, and a name nobody declared is an error listing
  those that are. The piece is an owner, not each badge: what a plugin
  badges under one owner (one badge per pane) is the plugin's, the way a
  module's text is.
- **A look is a theme plus `init.lua` lines, and a profile can carry
  both** (F11). The theme never names pieces, for the reason a theme
  cannot regroup the bar's modules. So `choose_theme` from a look with
  buttons to one meant to have none keeps the buttons. A profile
  (`ranma.profile`) already carries theme keys and bar sides, and now
  carries `titlebar` as well. A look that needs both halves is shipped as
  a profile, and switching profiles switches the whole look.

**The mouse**

- **A button is a piece with an `action` or an `on_click`.** A plain left
  press on its cells runs it and takes the press. Every other cell of the
  row is still the move drag, so the one rule for the mouse holds, with
  holes where a config put buttons. The pane under the pointer is focused
  first, as for a mouse bind, so `close_pane` closes the pane clicked.
  `hover_style` is the role while the pointer is over the piece (R4: the
  same word as the bar modules'). There is no pressed look: a press runs
  the action at once and there is nothing to show between the two.
- **A `title` mouse target**: `ranma.mouse("double@title", "toggle_floating")`
  hears the row's cells that are not buttons. It is matched before `border`
  and falls back to it, so a `double@border` bind written before this keeps
  working on the top edge. A plain `left@title` is refused, as
  `left@border` is.

**Narrow panes** (F7)

Budgeting as the bar does (right side first) was what was proposed, and
the mocks showed it break: at 18 columns a pane showed three buttons and
no title, with the `⇉` gone. The marks must stay. So the row gives way by
**priority, across sides**. Each piece has a `priority`, and the built-ins'
defaults make the handoff's ladder. Things go in this order:

1. the badges' words;
2. the title is cut to four letters;
3. calm badges (dim, normal, accent);
4. buttons other than close (float, then zoom with the defaults);
5. the title's name, though `⇉` and the icon stay;
6. urgent badges;
7. close and the index, last.

A config's own pieces fit in by their `priority`. A piece is cut with `…`
only at step 2, which is the title's. A button is never cut, because half
a glyph is not a button: it is dropped whole.

**Also decided**

- **Per pane**: a rule's `style` and `pane:style` may set the `title_bg_*`,
  `title_fg_*` and `state_*` colours and the corners, which are pane-shaped
  looks ("Looks a single pane may override"). They may not set `edges` or
  `title_ground`, which shape the row for every pane, nor the pieces, which
  are the config's.
- **The scrollbar in the padding** (F12): with no right edge and
  `panes.padding_right` of at least 1 (c439), the thumb sits in the padding
  column. With neither there is no scrollbar, as before.
- **Unchanged**: a nested pane drawn without a border has no title row
  either; the built-in theme draws exactly what it draws today; pickers,
  sheets and toasts keep their frames (card c441's question).

Left out: images or pixel icons (a cell is a cell), animation (hover is a
redraw on a pointer event, not a transition), a selector language over
panes, and a GUI look shipped as a default.

### The bar on a side (2026-12-14)

`bar.position` is also `left` and `right` (card c525): on a wide screen rows
are scarce and columns are not. The brief is `doc/briefs/done/SIDE_BAR.md`, the handoff
`doc/handoffs/done/SIDE_BAR_MOCK.txt`.

- **One config.** `left`, `center` and `right` are the top, the middle and the
  bottom of a column, so a theme moves the bar and `init.lua` does not change.
- **A line is the unit, not a cell.** A row's formats, separators and caps are
  made to abut sideways. A column stacks blocks (`src/sidebar.rs`): a text
  that may share a line, a group, a list of rows, a text that wraps. The
  theme's workspace formats are a row's and do not apply: a workspace is a
  mark, a number, a glyph and a name.
- **The bar is drawn, clicked and hovered from one list**, `App::bar_cells`:
  pieces with a column and a row, on whichever edge. `App::bar_side` is the
  edge it is on *now*, which is what everything else asks; `bar.position` is
  only what the theme wants.
- **A rail and a sidebar are one bar at two widths** (`bar.side_form`). The
  rail is 6 columns, not 4: five of content hold `24.1G`, `100%` and `10:45`
  whole, and an odd width centres a one-cell icon.
- **A column falls back**: a sidebar that would leave the panes under
  `side_min_panes` columns is a rail that opens, a rail that would (or with
  under `side_min_rows` rows) is the bottom row. This is in `chrome::plan`
  with everything else that gives way, so a phone gets the bar it always had.
- **Opening never resizes.** `App::bar_rect` is the bar as drawn and pressed,
  open or not; `chrome().bar` is what the panes leave it. The pointer crosses
  that edge all day, and a resize makes every program redraw.
- **A rail's Lua runs when the module does**, not when the bar is drawn: the
  rows are kept beside the module's value, with the text they were made from.
  A value that came from a ranma inside this one has another text, and is split
  by the general rule instead.
- **A module need not know about rails.** Every plugin's is text made for a
  row, so `sidebar::split` takes its name off, finds its icon, glues `↓` to its
  number and puts a time first. `rail`, `rail_format` and `icon` are for those
  that want more.
- **Pills are the row's** (`stand`, `between_caps`): a theme is written once. A
  cap is half a cell across and half a row is a whole one, so a rail's pill is
  a tab, with quadrants (`▖▌▘`) in the gutter for corners. Its blank rows tell
  one from the next, so there they go after the modules with a priority.
- **Brackets on their side are a tree** (`nestbar::tree`), from the same
  reports. The inner ranma draws no bar, whichever side its own theme has it on.
- **A lent bar does not move or widen this one** (`nested_bar = "inner"`): its
  form, widths, edge and glyphs are this terminal's, as its position is, or
  focus moving into a pane would resize every one of them.
- **Departures from the handoff.** A digit-a-row clock was drawn and advised
  against; it is not the default, but `rail` may return five rows (the handoff
  had three), because the owner wants one. A rail that opens has no tooltips:
  at 150 ms each would flash before the bar opened at 300. `shift+b` is not in
  the key hint, which is full at 80x24 and is read by people with no side bar.
  `[bar.rail] pill_edge` is not a key: nobody has asked for other corners.
  The time is not bold, nor split from its date in a sidebar: both are one
  module's text.
- **What gives way is rows**, so the order is its own: blank lines, the
  title's lines, lines of one's own, modules by priority, the names in lists,
  the title.
- **An overlaid bar is never a column.** A nested ranma whose outer is too old
  to label borders draws its bar over its panes; a column there would hide
  twenty columns of them, so that one is the bottom row.

### Powerline bars: grounds, groups and arrows (2026-11-04)

The bar could make pills (each module between `bar.module_left` and
`module_right` on `colors.module_bg`, chips rounded inside) but not a
powerline bar. The code showed four reasons (`bar::boxed`, `bar::join`,
`render::piece_style`): every module stood on the one `module_bg`, and a
role's `bg` coloured only its text cells; a pill held one module; a cap
always stood on `bar_bg`, never on its neighbour's ground; and both sides
had the same caps, with the separator plain `dim` text. The design
addendum (`doc/briefs/done/TITLE_BARS_ADDENDUM.md`, answered in the same
handoff) drew four bars (grouped pills, classic powerline, one pill per
side, dots) and found ten more things (B1-B10).

- **A module's ground is its role's `bg`** when the role has one, and
  `module_bg` otherwise. Its caps follow its ground, and a role may carry
  caps of its own (c444). That alone gives each module a pill of its own
  colour.
- **Every built-in takes a `style`** (B1):
  `ranma.module("cpu", { style = "cpu" })`. Without it, the classic bar had
  to make each built-in a group of one only to give it a ground.
- **A module that is one chip takes the chip's ground** (B2). The mode
  module is the ` WM ` chip, so the arrow after it is drawn in `mode_bg`.
- **Groups are `init.lua`'s, because which modules go together is
  layout.** A table inside a side is one pill:
  `right = { "load", { "cpu", "mem", "clock", style = "sys" } }`.
  `style` names the role whose ground the group stands on; unset, it is
  `module_bg`. A whole side in one pill is a side holding one group.
  Inside a group, modules keep their own text styles and their own clicks.
  The group has caps only at its two ends, and `bar.group_separator`
  goes between its modules, on the group's ground. Groups do not nest.
  Today a table in a side is an error, so no config written before this
  changes meaning.
- **Separators take the colour of where they stand** (B5).
  `colors.separator` with `styles.separator` colours `bar.separator` on
  the bar's ground. Inside a group the separator takes its role's
  `separator` colour (`[roles.sys] separator = ...`), falling back to
  `colors.separator`, because one colour cannot read on every ground.
  Unset, `bar_dim` and the `dim` styles, as now.
- **`join = "pills"` (the default) or `"arrows"`.** With `arrows`,
  neighbouring pills on a side abut. Between them ranma draws the side's
  arrow in the left pill's ground on the right pill's ground (on the right
  side, the mirror). At the outer end of a side the arrow stands on
  `bar_bg`.
- **Each side has its own shape** (B6, B7): `[bar.left]`, `[bar.center]`
  and `[bar.right]` may each set `join`, `module_left`, `module_right`,
  `module_padding_left`, `module_padding_right`, `chip_left`, `chip_right`
  and `arrow`, over the bar's own keys of the same names. So a current
  workspace can be a square chip inside an arrow segment on the left while
  the right side stays round. Arrows point right on the left side and left
  on the right side by default. The centre takes `pills` unless it says
  otherwise, having no direction of its own to point in.
- **A cut keeps its caps** (B3). Today's `truncate` cuts the flat list of
  pieces, so a closing cap or arrow goes with the text. A group or a pill
  is cut with `…` inside its caps, and in `arrows` the cut segment keeps
  its arrow.
- **The centre can keep a floor**: `ranma.bar { center_min = 12 }` (B3).
  The centre gets only what the sides leave, so workspaces moved there were
  the first thing cut; at 80 columns the dots bar kept only the current
  dot. This is the floor `bar::fit_floor` already takes for the nested bar,
  given a setting.
- **Budgeting is otherwise unchanged**: right first, then left, then the
  centre.
- **The large bar ignores groups** (B8). Each module keeps its own square,
  thumb-sized chip; a shared ground under three-row chips buys nothing. A
  group is layout, so the large bar keeps the order and drops the grouping.
- **Unchanged**: a nested ranma's modules still follow by name, and in a
  group too; a theme and a config that set none of this look as today.

**Workspaces drawn as anything.** A row of dots, always shown, with the
current one bigger, was nearly possible: `workspace_format = " ○ "`,
`workspace_current_format = " ● "` and `show = "all"` load today.

- **A format per state**: `workspace_empty_format`,
  `workspace_urgent_format` and `workspace_activity_format`. Each is unset
  by default and falls back to `workspace_format`; the precedence is
  current, then urgent, then activity, then empty or occupied.
- **Hover is colour, over the state's own format** (B4):
  `colors.ws_hover_fg` / `ws_hover_bg`. The proposed
  `workspace_hover_format` is dropped, because it replaced the dot under
  the pointer and so the dot stopped saying what it was. Modules get the
  same thing as a `hover_style` role, as title pieces do. Pointer motion is
  already reported (pickers select rows by hover); a hover redraws only the
  bar, and only when the piece under the pointer changes.
- **How many show**: `show` also takes a number (`show = 5`: 1 to 5
  always, plus any higher one that is occupied), next to `"occupied"` and
  `"all"`.
- **Formats for different states should be the same width** (B9), and
  CONFIG.md says so. A cell cannot grow, so "bigger" is another glyph, and
  `⬤` is drawn wider than a cell by several fonts. The handoff's dots are
  three cells each, the current one `●` on a chip, so the row does not
  shift as focus moves.

**Messages go where the config puts them.** Any module could already sit
on any side, but a message (from ranma or `ranma.notify`) always took the
centre, so it hid workspaces moved there. `message` is now a module name: a
side that lists it shows messages there, in its place, and a config that
lists it nowhere gets the centre, as before. It may be listed once at most.
Listed on a side, a message takes no room while there is none, and when
one arrives it pushes into the centre, since the centre gets what the
sides leave (B10).

**A narrow bar drops what matters least (2026-11-05, card c447).** A bar
too wide for its terminal was cut: the right side kept whole, the left
cut with `…`, the centre given the gap. Nothing said what mattered, so on a
laptop half-screen the clock or the workspaces were cut as readily as a
load average. The owner first asked for a maximum share per group; a cap
alone does not keep anything (on a narrow bar every group is held to its
share and still cut) and wastes room on a wide one. What keeps the
important things is priority, the rule title rows already had
(`titlebar::lay_out`): a module or a bar group with a `priority` (0-100)
goes whole, lowest first and across all three sides (a tie, the leftmost:
left, centre, right), until the bar fits. A module with none is never
dropped, only cut as before, so a config that sets nothing draws as it
did. Dropping comes first, then `center_min` and the cut. A share of the
bar is still the right tool for what grows (a long title, a message), so
`max_width` (cells or `"30%"`, of the bar) cuts a module's own text with
`…`, and `min_width` pads it, so a reading that changes width does not move
its neighbours. Both are per module, on its text, inside its pill's caps;
a group's members each keep theirs. The large bar ungroups, so there each
module gives way at its own priority, else its group's.

With a nested ranma's workspaces expanded (`nestbar::fit_nested`, the
outer bar over ssh) the left side was built apart at first: the modules
before and after the workspaces finished as two sides, each with its own
arrow run, the workspaces between them wrapped in the centre's shape, and
nothing dropped by priority, so over ssh, the most crowded bar, neither
c445's arrows nor c447's priorities held (card c458). Now `bar_pieces`
gives `fit_nested` a closure that builds the whole left side from its
entries round the workspaces at each step of the ladder: one arrow run,
the workspaces in the left side's shape and in the workspaces module's
role. Modules go by priority before the ladder starts, measured with the
workspaces at its first (fullest) step: what the config said matters
little goes before the workspaces lose their names, which are part of
what the user is looking at. The workspaces are never dropped.

**A rule where it is listed: the `separator` module (2026-12-04, card
c499).** `bar.separator` is drawn between every two modules on a side,
so a bar wanting a rule between two groups of readings and not inside
them had none to put there. The rule is layout, so it is a module named
in `ranma.bar`, not a theme key: `right = { "net", "separator", "disk",
"cpu" }`, as often as wanted, and in a group too. Decided:

- **It is the separator, placed.** Its text (`ranma.module("separator",
  { text = " | " })`, `│` unset) is drawn in `colors.separator` and
  `styles.separator` on the bar's ground; in a group, in its role's
  `separator` colour on the group's ground, as `bar.group_separator`.
  No pill, no caps, no padding of its own, so it takes only `text`:
  `style`, `priority` and the widths are errors naming the offender.
- **The two never double up.** Neither `bar.separator` nor, in a group,
  `bar.group_separator` is drawn on either side of it.
- **It never dangles** (`bar::settle`). It shows only between two
  modules that show on the same side or in the same group: at an edge,
  beside another rule, or with nothing shown on one side, it is hidden,
  and rules in a row are one. "Beside" means the nearest module that
  shows, as `bar.separator` skips an empty module: in `a, separator, e,
  b` with `e` empty, the rule stands between `a` and `b`.
- **It goes with its neighbours, never alone.** It has no priority (a
  group's does not reach it on the large bar either), so dropping by
  priority never takes it; when what is beside it goes, the rule above
  hides it. A cut that lands on it shows the `…` in its place, never part
  of the rule.
- **The large bar keeps its column of air** either side of the rule, as
  it keeps one between chips. With `join = "arrows"` a rule breaks the
  run of pills: it stands on the bar's ground, the arrow before it onto
  the bar and the one after it off it.
- **A lent bar carries its text** (`WireBar::separator`), so over ssh
  with `nested_bar = "inner"` the host's rules look as they do at home;
  an older inner sends none and the outer's text is used.
- **Duplicates.** `ranma.bar` refused no name listed twice before this,
  so nothing had to be loosened for it.

### Mouse binds (2026-10-13)

The mouse did what ranma decided (focus, drag a border, a menu on the right
button), and a plugin heard only Ctrl or Alt clicks in a pane's text, through
the `click` hook. `ranma.mouse("alt+middle@pane", "close_pane")` lets a
config bind the rest. Decided:

- **Its own function and table**, not mouse names among the keys: a click
  has a place as well as a chord, and the which-key hint and help list keys.
- **Three targets**: a pane's text, a pane's border, the background. Not the
  bar or tab bars, whose pieces already have their own clicks (`on_click`).
- **Nothing is taken from its owner**: a pane's plain presses and wheel are
  its program's (and Shift is the terminal's selection), so a bind there needs
  Ctrl or Alt; a plain left press on a border is the drag that moves and
  resizes, so it cannot be bound. Both are load errors saying why.
- **It acts on what was clicked**: the pane under the pointer is focused
  first, so `close_pane` closes that pane.
- **A bind wins and takes the press**, in every mode, before ranma's own
  handling and before the `click` hook; one press, one effect.
- `double` is a second left press on the same cell within 400 ms; the first
  press still does what it did, so a double click on a pane's text still
  focuses on the first.

### A hook that can say no: `before_close` (2026-10-13)

Hooks only hear; `before_close` is the one that answers. Returning `false`
keeps the pane, which is tmux's `confirm-before` for a pane still running
something, written in Lua with whatever question a plugin wants to ask.
Decided:

- **Only your closing asks**: the close key, the pane menu, a toolbar
  button. A program ending is not a request, `pane:close()` is a plugin's
  own decision, and quitting or detaching must never stall on a question.
- **Only `false` keeps it.** `nil`, any other value and an error let it
  close: a hook with a bug must not make panes unclosable.
- **The same time budget as a bind**, so a hook that hangs is stopped and
  the pane closes.

With it (2026-10-13): `layout_change`, `pane_resize` (once per settled size,
only panes whose size changed), `float_change` and `workspace_rename` (not
when the name stays).

### Whole workspaces move as one (2026-12-17)

The owner asked for workspace commands: move a whole workspace to another,
swap all of one's panes with another's. Moving a pane (`move_to_workspace`)
and a workspace to another session existed; within a session, nothing moved
more than a pane at a time.

- **`swap_workspace N` trades the two whole**, panes, name, layout and
  marks, because a workspace's name and layout describe its panes, and a
  swap that left them behind would rename both. **The view follows** the
  current one, as tmux's `swap-window` does: what you were looking at
  stays on screen under its new number.
- **A swap with nothing there is a move.** One action, not two: "move
  workspace 2 to 5" and "swap 2 with 5" differ only in whether 5 had
  anything, and `next`/`prev` reorder the row with the same action.
- **`merge_workspace N` takes the panes and leaves the rest**: the name and
  layout stay with the emptied workspace (which goes unless named), since
  the workspace merged into keeps its own. Tiles are placed as a pane sent
  there is, floats keep their rectangles, the focused pane stays focused.
- **Their keys are in the `y` folder**, under a `workspace` heading. Not at
  the top: the workspaces group is at its nine rows at 80×24, and a row in
  sessions pushed ranma off the hint at 120×35, where history has to stack
  under sessions (see "Every action has a key").
- **A family given a group of its own still folds.** Until then a key that
  named a `group` always stood alone, so the ten digits in the `y` folder
  were ten rows; folding now goes by kind, modifiers and the bind's group,
  and such a family comes after a built-in group's own rows, as any bind
  naming a group does.

### Closing a workspace stays where you are (2026-12-21)

`close_workspace [N]` (c558) closes a workspace whole: every pane in it, then
its name and layout. Until then a workspace went only once its last pane was
closed by hand, one `q` at a time.

- **The view never moves.** Closing workspace 5 from workspace 2 leaves you on
  2 (the owner's call). Going there first would show you panes you are about
  to lose, and then drop you on an empty number. Closing the current one leaves
  you on its number, empty, as closing its last pane does.
- **It asks only when closing loses something.** That is a pane whose
  foreground is not its shell at a prompt (the test saved layouts already use,
  `Pane::running`), or a workspace holding every pane, because closing them
  all ends ranma. The question names the programs ("ending nvim and cargo"),
  so `y` is answered knowing what ends. Shells at a prompt close without asking:
  `reopen_pane` brings each back in its directory.
- **The question holds the panes it asked about.** Only those still in that
  workspace close when it is answered. A pane opened there while it was up
  stays, and so does the workspace holding it.
- **Each pane closes as `close_pane` closes one.** `before_close` is asked per
  pane and can keep one, and then the workspace stays with its name: a
  workspace half closed by a hook is still somebody's. Each is remembered for
  `reopen_pane`.
- **Its keys.** `y q` closes the current one, beside the other whole-workspace
  keys, as `q` closes a pane. Closing one by number is `Ctrl+X` in the
  workspace switcher, as the server switcher's `Ctrl+X` kills a server. No ten
  digit binds: the `y` folder's digits already swap, and Ctrl+digit reaches
  ranma only on terminals with the kitty protocol.

### A closed pane is remembered, not kept (2026-12-17)

The owner closed the wrong pane and could not tell which one it had been.
Two ways to give one back were weighed. **Holding it**: `close_pane` hides
the pane and its process for a grace period, and reopening brings back the
same process, scrollback and all. **Remembering it**: the pane closes as
before, and what it was is written down. The owner chose remembering, with
enough of the pane kept that one which cannot be started again as it was (a
conversation with an agent, a REPL) still says what it was about. Holding
would have made every close lie for a while: a pane closed to stop a dev
server would leave it serving until the grace ran out.

So `close_pane`, once `before_close` lets it, first asks the pane what it
is while its process can still answer: its name, its title, its foreground
program, its directory and command (as a saved layout asks), and its last
1000 lines. `$XDG_STATE_HOME/ranma/closed/` keeps an index of the last 50,
newest first, and a text file each, which starts with a header saying the
same in words, so the file means something opened on its own.

- **Only a close you asked for.** A program that ends on its own is not
  remembered: its directory is no longer there to ask, and the floats that
  close when their command ends (`logs`, a picker's pager) would bury the
  pane you meant among them.
- **One index for every server**, so a pane closed in one terminal is
  reopened from another, where you went looking for it. Two servers
  closing at the same moment can lose one of the two records; the write is
  whole (a temp file renamed) and never corrupt.
- **Reopening is a new shell with the command run**, the restore offer's
  `Enter`: in its directory (home when gone), as a tile in the workspace
  you are in, since the one it left may be gone or full. Its name comes
  back; its title is its program's to set.
- **A reopened pane stays listed**, marked, so its text can still be read;
  `reopen_pane` goes past it, so pressing it again walks back through what
  was closed, as a browser's reopened tabs do.
- **No setting yet** for how many are kept or how much text: 50 and 1000
  lines are about 5 MB at most, and nobody has asked to change them.
- Not in the core: knowing how a particular program resumes (an agent's
  `--continue`). The text is what ranma can keep for any program.

### A line editor seen from Lua: `pane:cursor()`, `pane:alt_screen()`, a mode's cursor (2026-10-26)

vi.ranma (the vi.lua above, made a plugin) puts a vi NORMAL over shells and
Claude Code's prompt. Without these it sent emacs keys blind: it could not
tell where the cursor stood, so `f`, `t`, `e`, yank and paste were out of
reach, and it told a full-screen program from a shell by the process's name,
which fails over ssh (the name is `ssh`, whatever runs on the far side).
Decided:

- **The cursor comes with its line, read in the core.** `pane:cursor()`
  gives the line under the cursor with its soft-wrapped rows joined and the
  cursor's offset in it in **characters**. Columns count cells and Lua
  indexes bytes; a line editor moves one character per arrow, so characters
  are the unit a script can act in. Joining rows in Lua from `:lines()`
  cannot be done right: each row is trimmed, and a space at the wrap point
  is gone.
- **What was typed is the run under the prompt's `B` tag through the
  cursor.** OSC 133 `B` is where the command line starts (the tags of
  `pane:marks()`). The tag stays open until the next mark, so a right prompt
  drawn after `B` is tagged too, but it is drawn past a gap of cells nobody
  wrote, and a run that starts after the cursor is not input. Shells that
  send no `B` get `input = nil` and a plugin falls back to the program's own
  keys (`home`, `end`), as before. Not marks' `command` line plus a column:
  that would hand the cell-versus-byte problem back to every plugin.
- **An empty line is the PTY reader's to say.** A prompt drawn again after
  `B` (zle-line-init, powerlevel10k's async git status) is printed under
  the old `B` tag, and the new `B` lands only on the first character
  typed: with nothing typed, the grid cannot tell the prompt from input.
  So the reader keeps one more fact per pane, whether a `B` is waiting for
  its character, and then the input is empty at the cursor. Found on the
  real prompt, the same day (2026-10-26).
- **A mode can let the program have the keys it does not bind**
  (`pass`). A user mode used to swallow them, as WM mode does, which suits a
  table of ranma's keys and not a layer over a program's: in vi.ranma's
  NORMAL, `alt+f` and `ctrl+r` are the shell's and should stay so. Plain
  characters stay swallowed under `"modified"`, since a stray letter typed
  into a shell is the mistake a mode exists to prevent.
- **Copy mode leaves a user mode, and says so.** It set its mode directly,
  so a user mode it was entered from stayed set under it and outlived it,
  and `mode_change` heard neither its start nor its end. It goes through
  the same switch as every mode now, and `mode_change` names it `copy`.
- **A suggestion is not input.** zsh-autosuggestions and fish draw a
  suggestion after the cursor, under the same `B` tag, and accepting it is
  the editor's business: a vi layer counting it as typed text sends Right
  into it, which accepts it. Nothing in the grid says "suggestion" but its
  look, so a trailing run after the cursor drawn dim or grey (colour 8, the
  grey ramp 232-255) is left out, with the blanks zle draws around it. A
  comment typed in grey at the end of the line, after the cursor, is left
  out with it; that is the price of reading looks, and the smaller one.
- **"A full-screen program" is the alternate screen**, not a list of
  names: editors, pagers, `htop`, `fzf` and a ranma all switch to it, here
  or over ssh. `screen_change` is seen on a pane's wakeup and as a pane
  comes into view (a pane out of sight sends no wakeups until it is drawn),
  never during a frame, since Lua does not run on the render path. It is
  looked for only while a hook listens, as it costs the terminal's lock, and
  a reload seeds the state quietly instead of reporting every open editor.
- **A mode can set the cursor's shape** (`cursor = "block"`), over the
  program's while it is on: NORMAL shows at the cursor, where you are
  looking, and not only in the bar. Hidden stays hidden.

### Small things a terminal is expected to do

- **New panes start where you are.** A new pane, an `exec`, a new session and an
  empty scratchpad all start in the directory of the focused pane's shell, read
  from `/proc/<pid>/cwd`, so it follows every `cd` with no shell integration.
- **Colour queries are answered.** Programs ask the terminal for its colours
  (OSC 10/11/12 and 4): nvim picks light or dark from the background. ranma has no
  colours of its own, it draws with the host's, so it asks the host once at
  startup and answers from that, with any colour a program set itself taking
  priority. The startup query ends with a DA1 request, which every terminal
  answers after everything before it, so reading stops the moment the host has
  said all it will: a host that ignores colour queries costs one round trip, and
  no late reply is left in the input to turn up as keystrokes. The palette is
  read once; a host that changes colours while ranma runs is not followed.

### The mouse: top border moves, the rest resize

One rule for every pane in every mode, so it is learnt once: the top border is
the title bar, every other border resizes. Moving a tile is drag-and-drop onto
another tile's side, which is the operation keyboards make awkward ("put this one
under that one") and a pointer makes obvious; the half it would land in is
outlined while dragging. Resizing a tile moves the edge it shares with its
neighbour, found at whatever depth of the tree the neighbour is, not the nearest
split around the pane. The PTYs are resized once, on release: a program getting a
SIGWINCH per mouse event redraws dozens of times for one gesture.

Capturing the mouse also takes the host's selection away, so ranma selects
itself: a drag in a pane's text selects there (and only there, unlike the host's
selection across the whole screen), double and triple clicks take a word and a
line, and release copies to the clipboard over OSC 52. A program that uses the
mouse keeps its clicks; Shift still reaches the host's own selection. The
mouse reports cells, not which half of a cell the pointer is on, so a drag
always includes both the pressed cell and the one under the pointer, whichever
way it goes; sides fixed for a forward drag made a backward one drop the cell it
ended on, and with it a pane's first column.

### Resize keys point where the border goes (2026-10-14)

`resize <dir>` was Hyprland's `resizeactive`: right and down grew the pane,
left and up shrank it, whichever border that moved. On a pane with a
neighbour after it that reads right, but the right-most and bottom panes
have only a border before them, and there it ran backwards: `→` pulled the
border left, `←` pushed it right. Half the panes on any screen resized
against the arrow. Hyprland gets away with it because Super+arrow is read
as grow and shrink there; in a terminal, next to arrows that focus and move
by direction, it was read as a direction and felt broken.

Now the arrow is the direction the border moves, as tmux's `resize-pane -L/-R`
does and as dragging a border with the mouse already did. The border is
picked as before (the one shared with the next sibling, else the previous),
so a left or top pane behaves exactly as it did; only panes with nothing
after them change. A floating pane and a strip's column keep moving their
right or bottom edge, which already went the way the arrow pointed.

### Toasts, and a socket per ranma

**The pointer on a toast stops the time of all of them** (2026-12-06,
`toasts.pause_on_hover`). All, because one going above the pointer's would
move that one away just as it is clicked. Only motion starts it, so a pointer
left lying in the corner does not keep every toast that comes up there. A
terminal never says the pointer left its window, so lost focus, a resize and
typing end it as well.

A notification that sits in the bar until the next key is easy to miss and easy
to lose, so there are toasts: boxes at the top right that stack, expire, and
never take focus or keys. The bar message stays for what it is good for, ranma's
own one-liners ("workspace 5 is empty", a paste that could not run), and goes
after five seconds (2026-10-08): it used to wait for a key in WM mode, so an
error said once stayed in the middle of the bar for as long as you typed into
programs, which never clear it. The clock is started by the loop noticing a new
message, not by the sixty places that set one. The useful source of them is the shell — "tell me when
this build is done" — so each ranma listens on a Unix socket of its own and puts
its path in its panes' environment. `ranma notify` in a pane reaches exactly the
ranma it runs in; with two terminals open, each gets its own. The socket is in
`$XDG_RUNTIME_DIR`, mode 0600, one request per connection, a few lines of text.
Once it existed, `ranma action` came for free: any bind's action, from a script.
`ranma open` is the one request that is more than an action: session, workspace,
directory, command and names in one go, because doing it as a chain of actions
means renaming "whatever is focused now" and hoping nothing moved in between.

**Scripts can drive panes** (2026-09-29, from tuios's send-keys and
capture-pane): `ranma panes`, `send`, `capture` and `wait` over the same
socket. They are *queries*: the connection's thread hands the request to the
window manager and waits for its answer, so everything is read and written on
the one thread that owns the state, as with every other event. `open` became
one too, answering with the new pane's id, since a script that opens a pane
wants to address it next. Text is typed, not pasted, by default: a newline is
Enter (`\r`, what the key sends), which is what a script sending a command
means; `--paste` is there for text that should arrive as a paste. Pane ids are
the ones every pane already had in `RANMA_PANE`. This is plain IPC, the same
in kind as `ranma action`; nothing in it knows about agents (a non-goal).

**`ranma popup` is `open` plus `wait`** (2026-09-29, from tuios's popups and
tmux's `display-popup -E`): the CLI opens a centred float running the command
with its stdout sent to a file only the user can read, waits for the pane,
and prints the file. Capturing through a file, not the PTY, is what lets a
picker work: fzf draws on the float's terminal and prints its answer to
stdout, and the two never mix. The window manager only learned two generic
things for it, both on `open`: `float` (a centred size) and `return_focus`
(when the pane closes, focus goes back to where it came from instead of to a
neighbour by geometry). It is for scripts in panes; a bind that waited on it
would deadlock the thread that has to open it.

**What alacritty_terminal drops, ranma now catches** (changed 2026-09-29).
This said programs' own notifications (OSC 9 and 777) could not be toasts,
because catching them meant parsing the PTY stream a second time. The shell's
command marks (OSC 133) wanted the same thing, for a `command_finished` hook,
so the cost was measured against a cheaper way of doing it: the event loop is
generic over its PTY, and ranma hands it a wrapper whose reader looks at each
chunk as it is read. The look is one search for an ESC byte, and a read with
none (almost all of a flood) is done after it. Only after `ESC ]` are bytes
looked at one by one, up to 4 KiB, and only 133, 9 and 777 are kept, for
their meaning, not their text. The bytes are never changed and still reach the
emulator whole. Measured on the commit before it and after, three runs each:
three million lines flooding a pane took 98-105 ticks of server CPU without
the reader and 98-108 with it, which is noise.

So a program's OSC 9 (`printf '\e]9;done\a'`) or OSC 777 notification is a
toast, named after its pane when it gives no title (a ConEmu `9;N;...` progress
report is not one), and a shell that marks its commands (133;C when one
starts, 133;D;status when it ends) fires `command_finished` with the status
and how long it ran. A 133;D with no 133;C before it is the prompt after
nothing ran, and fires nothing. The same reader is where images (the kitty
graphics protocol) would have to be caught, when that comes.

**The message outranks its sender** (2026-10-08). The toast was one string,
`title: body`, wrapped to three lines with an ellipsis at the end, so a pane
titled `user@host:/a/long/path` filled all three and the ellipsis took the body:
a notification arrived, and said nothing. A toast now keeps its source apart
from its text. Whole when the two fit; otherwise the source is cut in the
middle to one line (its ends, the host and the directory, say the most) and the
text gets the other two. The smoke test found it: run from a deep scratch
directory, its `osc-toast-ok` never showed.

### The tmux shim: a stated subset, grown only from its log

Some programs open panes of their own by driving tmux; Claude Code's agent
teams is the one that matters here (2026-09-29, from tuios's tmux-shim). Found
inside tmux, it splits a placeholder pane per teammate, names it, replaces the
placeholder's process with the teammate (`respawn-pane -k`), and kills the
pane when the teammate is done. Inside ranma there is no tmux, so those
teammates could not get panes.

`ranma tmux-shim -- CMD` runs CMD with a `tmux` first on its PATH that is the
ranma binary, `TMUX` naming this ranma's socket, and `TMUX_PANE` the pane it
ran from. Called as `tmux`, ranma answers a call whose `TMUX` (or `-S`) names
its socket, and hands anything else (`-L`, another socket, no ranma) to the
next `tmux` on PATH, so a real tmux keeps working under the shim. It is off
until asked for, per command.

**The subset is a list, not a direction.** "Matching tmux feature for feature"
is a non-goal, and a shim is how that happens one `#{format}` at a time. What
it answers:

| tmux | ranma |
| --- | --- |
| `split-window` `-d -h -v -b -t -c -P -F` | `ranma open --beside`: `-h` right, `-v` below, `-b` the other side, `-d` in the background. `-l`/`-p` (sizes) are accepted and left to the layout |
| `respawn-pane -k -t -c` | the pane's process replaced in place (below) |
| `send-keys -t -l` | `ranma send`: key names (`Enter`, `C-c`, `M-x`, `Up`, `BSpace`, `F1`...) as keys, other words as text |
| `capture-pane -p -t -S` | `ranma capture`; `-J` and `-E` noted as not honoured |
| `display-message -p -t -F` | a format for a pane; without `-p`, a toast |
| `list-panes -t -F -s -a`, `list-windows`, `list-sessions`, `has-session` | from `ranma panes` |
| `kill-pane -t`, `select-pane -t -T` | close, focus, rename |
| `select-layout`, `resize-pane`, `set-option`, `set-window-option`, `set-hook`, `show-options`, `refresh-client`, `start-server` | accepted, do nothing: ranma owns layout, style and options |
| `new-session`, `attach`, `kill-session`, `kill-server`, `switch-client`, `detach-client` | refused: the shim never starts or ends a session |
| `-V` | `tmux 3.4` |

The map: the tmux session is the caller's ranma session (nothing reaches
another), window `@N` is workspace N, pane `%N` is ranma pane N. Formats take
`#{var}`, the one-letter aliases, `#{?c,a,b}`, `#{==:a,b}` and `#{!=:a,b}`; an
unknown variable is empty, as in tmux. Every other command and every flag not
listed is an error naming it, **and every call not answered in full is logged**
to `~/.cache/ranma/tmux-shim.log` (command and flags only, never text). The
list grows from that log, when a real program needs more, and not otherwise.
(`#{client_control_mode}`, always `0`, came that way: Claude Code asks for it
on every start.)

**Respawning is ranma's, not a holder's.** tuios cannot swap a window's process
from outside, so every shim pane there runs a holder process that does it.
ranma owns its PTYs, so `respawn-pane` spawns a new PTY and emulator for the
same pane id, at the same size, and drops the old one, which hangs up the old
process. The old event loop's proxy is muted first: its last events, its exit
above all, would otherwise close the pane it used to be in.

**Panes the shim opens get their caller's environment** (2026-09-29). tmux
gives a new pane its *server's* environment; the shim's server is the command
it was started for, so every `split-window` and `respawn-pane` carries the
calling process's variables and the pane is spawned with them over ranma's
own (ranma's `TERM` and `RANMA_*` still win, `TMUX_PANE` names the new pane,
and what belongs to one shell, `PWD`, `SHLVL` and the like, is left out). It
matters more than it looks: Claude Code starts a teammate with `env` and a
short list of variables it forwards, and `CLAUDE_CONFIG_DIR` is not on it. So
under `ai max2`, which selects its profile through that variable, teammates
spawned with ranma's environment ran on the default `~/.claude`, another
account or none. With the caller's, they run on the lead's profile, and a
teammate's own `tmux` calls reach the shim too, since `PATH` and `TMUX` come
along.

### ranma inside ranma

Nesting (ranma over SSH in ranma) is solved by the inner ranma telling the
outer one it is there, through the one channel that crosses a terminal emulator
and an SSH connection: the window title. Each ranma sets its host's title to
`⧉ ranma · <focused title>` (restoring the previous title on exit, with the
xterm title stack), and a ranma that sees the marker on its focused pane passes
it every key. The marker is stripped wherever a title is shown.

The alternative, a lock key toggled by hand, puts the bookkeeping on the user;
this makes the common case (act on the ranma whose panes you see) need nothing.
The rare case, an outer level, has its own key, `outer_leader`, which enters the
outermost ranma's WM mode, and pressed there again goes one level down. For that
to walk several levels, a ranma that is in WM mode (or has such a ranma inside)
marks itself engaged (`⧉ ranma+`), and an outer ranma passes the outer leader on
to an engaged one instead of stopping. Marks travel through pane output, so a key
pressed in the same instant as the one before can arrive ahead of the mark.

**The title goes with every report** (2026-11-05). The outer takes an
inner's report (its workspaces, modules, colours) only while the pane's
title carries the mark, so that a ranma that ended leaves nothing behind.
The inner sent its title only when it changed, and the report whenever
anything in it did. An outer that lost the title, overwritten by whatever
wrote to it there, then ignored every report after it until the focused
pane's title happened to change: the inner's workspaces were gone from
the outer bar, over ssh, until another terminal attached to the server and
its redraw sent the title again. What overwrote it was not found. Now the
title goes again before every report the inner sends, so a lost one is
back within a report (seconds, with any module ticking). It is a few
dozen bytes, only to a ranma around this one, and only when the report
changed.

**The pointer follows the keys** (2026-10-13): in the text of a pane that
holds a ranma, the outer's Ctrl/Alt `click` hook, `hover` hook and `@pane`
mouse binds stand aside, and the press goes down as the program's mouse
input. They act on the text under the pointer, which is the inner ranma's
to read: an openpath on the outer resolved the inner machine's path on the
wrong machine, found nothing, and swallowed the click, so the menu never
opened. Borders and the outer's own chrome stay the outer's, as the outer
leader does.

The mark also says **where**: `⧉ ranma@vps · nvim`, so the tab of the terminal
on the desk names the machine you are on. Only the innermost host is carried,
never a chain (`@a@b@c` would be noise, and would grow with every level): a
ranma announces the host a ranma in its focused pane names, else the
destination of an `ssh` running there (read from `/proc` like the workspace
programs, so a plain `ssh box` with no ranma on the far side counts), else its
own name when its client came over SSH (`title_host = "ssh"`, the default;
`"always"` and `"never"` too). The client says whether it came over SSH in its
hello, since a server started at the desk may be attached from afar, and the
reverse. A mark read with a chain in it anyway keeps only its last host, so no
level can make one longer.

Building this found two bugs that were there all along: a pane's wakeup flag was
re-armed *after* a frame was drawn, so output arriving during the draw was left
undrawn until some other event (a nested ranma, whose frames arrive in pieces,
showed every change one keypress late); and keys typed while ranma was starting
were read along with the host's colour replies and lost. The flag is re-armed
before drawing now, and early keys are handed to the first pane.


**One bar for nested ranmas** (2026-09-29; designed from
`doc/briefs/done/NESTED_BAR.md`, handoff in `doc/handoffs/done/`). Two ranmas
used to draw everything twice: two bars, two clocks, the title four times, a
border around a border. Now the outermost bar shows the workspaces of the
ranmas inside it, in brackets after the workspace holding each, and an inner
ranma it shows draws no bar.

*The channel* is a private OSC (51377), which terminals and alacritty_terminal
ignore and SSH carries as output. A ranma's client asks at attach, in the same
batch as the colour queries and before DA1: `51377;?`. A ranma around it sees
the question on its PTY scanner (see "What alacritty_terminal drops") and
answers into the pane, `51377;ranma;1;2` (see "An unfocused nested ranma is
a label on its border" for the second number); its answer is sent before the parser's
reply to DA1, through the same ordered channel, so it arrives before the
reading stops. A plain terminal answers nothing, and an outer ranma with no
bar of its own (and none to pass the workspaces on to) does not answer. The
client passes the answer in its hello (`outer`), per attach. A ranma told it
has an outer ranma then sends reports, `51377;report;<json>`, only when they
change: its session, accent, workspaces with their keys, mode, message, outer
leader, and the report of the ranma in each workspace's focused pane, so a
whole chain arrives at the top. **Every report carries the protocol
version** (`nestbar::PROTOCOL`); one the outer does not know is ignored, and
a report arrives only from a build that asked. So either side a build behind,
or a plain terminal between them, gives exactly the bars of before.

*Shown means focused.* By default only the workspace on your path expands:
the current workspace's focused pane's ranma. So an inner ranma's workspaces
are in the outer bar exactly while its pane has focus, which it already
learns from focus events (ranma passes them to panes that ask). That is the
"told back, per pane" the handoff asked for, with no message of its own. With
`nested = "all"`, holders in other workspaces expand too, but those are not on
screen. While the inner's pane is not focused (beside another in the outer), the
outer writes a compact label of its workspaces on that pane's border, and the
inner draws no bar at all (2026-10-06, below). It never takes the row back from
its panes, since that would resize them on every change of focus in the outer.
**The window losing focus is not the inner losing it** (2026-09-29): the
outer forwards the terminal's own focus-in and focus-out to its focused pane,
except a pane whose ranma reports. There they meant "not shown" to the inner,
which drew its bar over its bottom row while the outer bar still showed its
workspaces, so switching desktop windows left two bars stacked. For a
reporting ranma, focus is only the outer's path. The cost: programs inside a
nested ranma no longer hear that the desktop window lost focus (an editor that
saves on focus-out, say). Passing that on would need its own message in the
report protocol, so the inner could tell the two apart.

*Drawing* is the handoff's, held to it cell for cell by `nestbar`'s tests: the
holder drops its program name and shows its number, inner items unpadded and
one space apart, brackets dim, the inner session's name after the holder's
number when it has several. The outer's current workspace is the only fill;
the deepest current one on your path is bold in its session's accent (the
theme's active colour without one); a current workspace between the two, or
of a ranma not on your path, is bold occupied. A collapsed holder takes the
urgent colour when anything inside is urgent, since no inner bar shows it.
Out of room, the left steps down a ladder, one whole level at a time: other
expanded holders collapse, then second-level names go, then inner names, then
outer names, then names on your path; numbers never, since they are the keys
and the click targets. The centre title gives way first, and below 12 cells
is left out rather than cut to a stub. With nothing to expand the bar is
`bar::fit` as always, exactly.

*Borders:* a pane whose ranma reports has no title on its border, and when it
fills its workspace (alone, or fullscreen) no border at all. Beside another
pane it keeps the border, which marks the split and the outer's focus.

*Clicks* on an inner workspace type what reaches it: the outer leader once per
level down (each ranma in WM mode passes an unbound outer leader one level
further), that level's key for the workspace, and Esc when its WM mode is
sticky. The report carries each workspace's key and the outer leader, so a
user's own binds work.

*The pane strip* (2026-10-08): the report carries the panes of the inner's
workspace on screen (`panes`: each chip's label, and which has focus), and
the outer's `pane_strip` shows those of the innermost ranma on the path with
two or more, falling back to its own. The strip says what focus is among, and
behind a holder focus is among the inner's panes; without this an `ssh` pane
alone in the outer's workspace left the strip empty however many panes the
ranma inside had. Two levels' strips are not merged: the innermost with
something to choose between wins, as the deepest message does. Its chips are
not click targets inside: there is no key per pane to type, so a click
focuses the holder. A field with a default, so no protocol bump: an older
outer ignores it, and a report without it has none.

Where it departs from the handoff, and why:

- "Shown" is told back through focus events rather than a message of its
  own: in the default the two are the same thing, and focus events already
  reach every level.
- An inner ranma whose pane is not focused drew its bar over its bottom row
  instead of taking the row back, so focus moving in the outer never resized
  its panes. Since 2026-10-06 the outer labels that pane's border instead
  (below), and the overlaid bar is left only for an outer of protocol 1.
- The inner's mode shows after `⧉` (`⧉  WM `), and its messages in the outer
  bar's centre: with no bar of its own they would otherwise not show at all.
  `⧉` stays, as the brief asked, so a bare ` WM ` is always the outer's own.
- The 12-cell floor applies to the title only; a message is never left out.
- The ladder runs only when something expands, so a bar with nothing nested
  is not affected by it.
- Reports go out only to a ranma that answered: a plain terminal never
  receives the private sequence at all.

**A collapsed holder says how many are inside** (2026-09-29): ` 3:vps[2] `
is a workspace holding a ranma with two workspaces in use, shown while that
ranma is not the one you are in. Once it is on your path it expands, and its
workspaces say it themselves, so an expanded holder has no count. The count
is dim, clicks like its holder, and counts only workspaces in use: an inner
ranma's current empty workspace, or its `show_all` list, would otherwise
inflate it. The count goes with the name when the ladder drops names.
Both renderers draw it from `nestbar::in_use`: nestbar while something
expands, and the plain workspaces module otherwise. The first version put it
in nestbar alone, so with the outer moved off the holder, which is exactly when
a holder is collapsed and nothing else expands, no count showed. smoke.sh now
drives that case. This
departs from the handoff, whose mock
(`doc/handoffs/done/NESTED_BAR_MOCK.txt`) is left as it was drawn: the
lines that changed are pinned beside it in `nestbar`'s tests
(`SINCE_HANDOFF`), and differ from it only by the count.

**The outer's scratchpad leaves the inner ranma as it was** (2026-10-02).
Opening it over a workspace whose pane holds a ranma did two things there:
the pane, frameless while it filled the workspace, got a border, which
resized the inner; and the inner, told its focus was gone, drew its own bar
over its bottom row. Both went back when the scratchpad closed, so the
layout jumped twice for a quick shell. The scratchpad is a layer over the
workspace, so neither happens now: the frameless pane stays frameless, and a
reporting ranma under it is *held*. It hears no focus change while the
scratchpad comes and goes, though keys go to the scratchpad. Its workspaces
show only as the count after the collapsed holder until the scratchpad
closes. A held pane that leaves (a workspace switch, the scratchpad
emptied) gets the focus-out it was spared.

**A shown scratchpad looks current in the nested bar too** (2026-10-02). An
inner ranma reports `current` 0 while its scratchpad is shown, so none of
its workspaces looked current and its `S` stayed the plain occupied colour.
The outer's own `S` had the active background, but nothing marked where the
inner was. The inner `S` now takes the colour that ranma's current workspace
would: its accent on the path, the holder's colour off it.

**A ranma reached from the scratchpad is held by `S`** (2026-10-08). An
`ssh` started in the scratchpad reaches a ranma like one started in any
workspace: it asks, the outer answers, and it draws no bar. But a report
carried a nested report only per workspace (`Ws::nest`), so the outer had
nowhere to put this one: its workspaces showed nowhere at all, neither in
the outer bar nor on its own. The report now also carries `scratch_nest`,
what the ranma in the scratchpad's focused pane reported, and `S` holds it
the way a workspace holds one:

- shown, the scratchpad is the current workspace (`current` 0), so its ranma
  is on the path (`Report::on_path`, through `nest_of`) and `S` expands:
  ` 1:zsh  S [1:claude 2:zsh] `; with `nested = "all"` it expands hidden too;
- hidden, `S` collapses and counts what is in use inside, ` S[2] `, in both
  renderers (nestbar's and the plain workspaces module's), the count going
  when the ladder drops names at that level, as a workspace's goes with its
  name; urgency inside colours it urgent;
- in the compact label, `S` counts the same way at the label's first step,
  and an urgent one outlives the ladder as an urgent workspace does;
- a click inside an expanded `S` is a nested click with holder 0: the outer
  shows the scratchpad (never toggles it away) and types into its focused
  pane; a click on `S` itself still toggles it, as before.

No protocol bump: the field defaults to none, so an outer that predates it
reads the report as before and draws a plain `S`, which is what it did.

The title is not shown twice (2026-10-09): with a reporting ranma in the
focused pane, the outer's `title` module is empty, since the inner shows its
title on its own pane's border. A default rather than only the setting the
handoff suggested, because the duplicate is never wanted; `ranma.module("title",
{ nested = "show" })` brings it back. Only the title gives way: messages still
take the centre, which is where the inner's status is surfaced.

What it does not do yet: the host an inner ranma runs on is not reported
(the session name covers it when there are several).

**An unfocused nested ranma is a label on its border** (2026-10-06; designed
from `doc/briefs/done/UNFOCUSED_BAR.md`, handoff
`doc/handoffs/done/UNFOCUSED_BAR_MOCK.txt`). A ranma beside another pane in
the outer, with the focus on the other, used to draw its whole bar over its
own bottom row: the desktop bar squeezed into half a screen, a second clock
and date over the outer's, its `cpu` and `mem` modules, its toasts a second
time, and a row of the pane's output hidden for as long as it stayed
unfocused. The outer now writes a label on the edge of that pane's border
nearest its bar, right-aligned like which-key's footer:

```
╰──────────────── pc [1:zsh 2:nvim 3:logs S] ─╯
```

The outer draws it from the report it already keeps per pane
(`App::nest_labels`, `nestbar::label`), and the inner then draws no bar at
all, focused or not. It covers no pane cells.

*What it carries:* the name of the connection, as the workspace holding it
would be called (`ssh pc` is `pc`, else the host the inner's title mark names,
else `ranma` for one running locally), the session name when it has more
than one (`pc:work`), the inner's mode when it is not normal (` WM `, the
label's one filled cell: going back, the next key is a bind), and the
workspaces in use, one level only. A workspace holding a ranma shows its
count, `3:vps[2]`, never a second pair of brackets. Never shown: the clock,
the date, modules, the title, messages. Empty workspaces are left out except
a current one, since there is nothing in them to see from another pane.

*Colours,* all roles `render.rs` already had: the host `bar_fg`, the current
workspace bold occupied (`WsHolder`), the rest and the brackets `bar_dim`, an
urgent one `ws_urgent` bold, the mode its own colours, and the blanks around
the label the border's colour. The session accent is not used: it means "you
are here", which this pane is not.

*Out of room,* the label takes the first step that fits between `╰─` and
`─╯`, each step on top of the ones before: names go except the current one,
then the session, then the workspaces neither current nor urgent (and `S`),
then the current name, then the brackets (the host alone, `ws_urgent` when
anything inside is), then the host is cut with `…`. An urgent workspace
outlives everything but the host. `nestbar`'s tests hold every edge and all
21 ladder strips of the mock cell for cell.

*With no border* (`border.style = "none"`) the outer draws the same label over
the right end of the pane's last row, one blank cell either side, on the bar's
ground. It covers cells there, which is why it is only the fallback.

*Clicks:* a workspace in the label focuses the pane and goes there, typing
what reaches it as a click in the nested bar does; the rest of the label
focuses the pane. A click on the label never starts a resize of the border
under it. A float over the label takes its clicks.

*The protocol:* an inner ranma must know the outer labels its border, or it
would draw nothing and show nothing. The protocol is 2 (`EDGE_SINCE`), with
1 still understood both ways. The outer answers the hello `ranma;1;2`: a
version-1 inner reads only the first number and wants exactly 1, so it keeps
working as before; a newer one reads the last. An inner under a version-1
outer reports in version 1, the only one that outer reads, and draws its bar
over its bottom row as before; the outer labels only a report of version 2.
So a build behind on either side gives the old overlaid bar, not a blank.

Where it departs from the handoff, and why:

- The handoff said the outer keeps a report only for each workspace's
  focused pane and would need one per pane. It already kept one per pane
  (`App::reports`); what was per focused pane is the name cache, which now
  also covers every pane holding a ranma.
- The handoff asked to add the host to the report. The outer already names
  the connection itself, and better: what was typed (`pc`) rather than what
  the machine calls itself.
- The handoff saw a title on the nested pane's border and proposed dropping
  it. The outer already draws no title there; the title in the screenshot
  was the inner ranma's own frame.
- The handoff had the inner draw the no-border fallback. The outer draws it:
  it composes the pane's cells and knows its own border style, so the inner
  needs no word of it.
- The hello answer keeps `1` first and adds the newest version after it,
  which the handoff did not cover: a plain bump to `2` would have turned
  nesting off between this build and a version-1 one.
- A shown inner scratchpad (`current` 0) counts as the current workspace:
  `S` is bold and stays as long as a current name would.
- Modes other than WM (copy, search, link) show as the outer bar spells them
  after `⧉`; the mock draws only WM.

A message from the inner (a toast) used not to be shown anywhere while its
pane was unfocused; since protocol 5 the outer shows it (below, "Toasts from
a nested ranma go in the outer's stack"). A server one version behind its
client (between `install.sh` and the server's upgrade) refuses the outer's
answer `2`, so that one attach shows the bars of before nesting.

**Resizes are read off SIGWINCH, not from crossterm** (2026-10-01). A
nested ranma over SSH garbled whenever the outer opened its scratchpad over
it: the outer frames the pane then, which resizes it, and reports focus to it
in the same instant. Both crossed SSH in one burst, and crossterm drops the
signal when one wakeup of its poll has both input and SIGWINCH: it returns the
first key parsed and discards the rest of the batch, and mio's epoll is
edge-triggered, so the signal is never reported again. The inner went on
drawing at the old size, diffing against a grid that had been cut and grown
back, and both sizes' text stayed overlaid until something redrew it whole.
`winch` now takes SIGWINCH through signal-hook's own blocking iterator, which
misses none, and both input threads (the client's and a standalone ranma's)
drop crossterm's `Resize`. Several signals before the thread wakes are one
resize at the size by then. smoke.sh stops the client while a resize and a
focus report arrive, which puts them in one wakeup.

**An inner ranma in the outer's colours** (2026-10-08). A ranma over SSH
draws with the theme on the far machine, which lags the desktop's: a theme
rendered from the desktop palette (matugen) reaches the VPS only through a
dotfiles commit and a pull. With `theme_colors = "outer"` the inner draws
with the outer's colours instead. Decided:

- **Colours only, never the config.** `init.lua` is code and binds, and two
  machines have reasons to differ there; carrying it over a terminal would
  run one machine's Lua on another. Not `[styles]`, borders, gaps or the
  bar's shape either: those are what a host's ranma is shaped like, and the
  inner draws no bar beside an outer one anyway. What is left of an inner on
  screen is borders, floats, pickers and toasts, and colour is what makes
  them match.
- **Opt-in on the inner**, so a box can keep its own colours to tell it apart
  at a glance. The outer always sends: it costs one message per attach.
- **Sent once, with the answer to the hello** (`51377;colors;<json>`, just
  before `51377;ranma;...`), and never later. After the hello the inner
  client reads its terminal through crossterm, which would read an unasked
  OSC as Alt+`]` and then keys, typing JSON into the shell. So a theme
  changed on the outer shows inside at the next attach, not at once. Asking
  again on a reload would need a second reader for the client's input; not
  worth it for a theme switch.
- **Laid over the inner's own colours, key by key, leniently.** A theme
  file is strict because a typo silently ignored looks like a ranma bug. The
  wire is the opposite case: the two ends are different builds on different
  machines, so a role the inner does not know is skipped, one the outer did
  not send keeps the inner's colour, and a value that does not read is
  dropped alone. An unset optional role there is unset here, so it follows
  the outer's roles as it does on the outer. No protocol bump: the message
  is separate from the answer, an outer that sends none leaves the inner as
  it was, and every client strips OSCs from its start-up input, so an older
  inner ignores it.
- **What is sent is what the outer draws with**, so a chain carries the
  outermost colours down every level that asks for them.
- **Per attach.** The client passes them in its hello (`outer_colors`); a
  terminal with no ranma around it brings the inner's own colours back, and
  a config reload lays the outer's over the new theme again.

**The outer in the focused inner's colours** (2026-10-23), the reverse:
`theme_colors = "inner"` on the outer draws its whole frame with the
`[colors]` of the ranma in the focused pane, so moving into the VPS's ranma
recolours the desk around it, and moving out restores it. Decided:

- **Carried in the report**, not a message of its own: the report already
  goes outward on every change, as an OSC in the pane's output, which the
  outer's pane parser reads at any time, so there is none of the hello's
  read-once problem and a theme changed inside shows at once. The field is
  `colors`, ignored by an older outer; an older inner sends none and the
  outer keeps its own. No protocol bump.
- **The innermost on the path wins, relayed one level at a time.** Each
  ranma reports the colours from its focused pane's report, or its own
  theme's when none came, so the outermost reads only its direct inner's.
  Nested copies of reports (under `ws`, `scratch_nest`) go without them,
  so a chain costs one set of colours however deep, and a report past the
  OSC limit drops them after its modules.
- **The theme's own colours, not what it draws.** A ranma under `"outer"`
  still reports its theme's: reporting the outer's back to it would make
  the setting a mirror.
- **Followed once per round**, beside `report_outward`: focus or a report
  changing re-lays the colours only when the wire differs, so a quiet round
  costs a lookup and a comparison.
- **The whole frame, not the focused pane's border alone.** Asked for that
  way; the flicker of the frame changing as focus moves is the point (you
  see which machine you are on). A per-region variant would need colours
  per pane through every draw path.
- `[palette]` stays out, as with `"outer"`.

**The bar's modules follow the nested path** (2026-10-12, c310). The nested
bar carried an inner ranma's workspaces, mode and status, but none of its
modules. So with the VPS's ranma focused inside the PC's, the PC's bar kept
showing the PC's `disk` and `git`: the first describes the wrong machine,
and the second describes whatever directory the `ssh vps` pane started in.
The inner's modules kept running (a yielded bar still has its edge row, so
`shown_modules` counts them and `module_shown` fires), but nobody saw them.
Decided:

- **The inner reports its modules' output.** The report gains `modules`:
  name to pieces (text, and style by name), for every module of its own
  (`config.modules`, so plugins' and `cpu`/`mem`, not the built-ins the
  report already carries) that its bar configuration places. No protocol
  bump: like `panes` and `scratch_nest`, an outer that does not know the
  field skips it, and an inner that sends none leaves the outer as it was.
- **Replace by name, never append.** While the outer's focused pane runs a
  ranma that reports, a module in the outer's bar takes its value from the
  innermost ranma on the path (`nested_path`) that reports one of that
  name. `disk` then says the VPS's `/`, and `git` the branch of the pane
  focused on the VPS. Side by side would double every module and leave the
  reader to work out which is which. A module no ranma inside reports keeps
  the outer's value.
- **What a ranma draws is what it reports**, so a chain of three carries
  the innermost value all the way out without the outer knowing the depth.
- **`nested` on `ranma.module`**: `"follow"` (default), `"own"` (always the
  outer's: a clock), `"hide"` (follow, but blank when nothing inside
  reports it, for facts about the focused pane that are wrong about an ssh
  pane). The default `datetime` and `clock` are `"own"`: the desk's time is
  the one wanted, even focused on a machine in UTC. Follow is the default
  because most modules a plugin adds describe where the focus is.
- **Style roles travel by name**, looked up by definition on the way out
  (two roles defined alike are one style there, whichever name goes) and
  resolved against the outer's theme on the way in. A name the outer's
  theme lacks is drawn plain, not as `unknown style`: the wire is lenient
  for the same reason `theme_colors` is, two builds with two themes.
- **Clicks stay local.** A followed module runs the outer's `on_click`.
  Forwarding clicks would carry actions across the wire, which belongs to
  a message channel, not to the report. *Superseded on 2026-10-14, below.*
- **Never at the cost of the workspaces.** The outer's OSC reader drops a
  sequence past 16 KiB whole, so a report that would exceed it goes without
  its modules. A report is re-sent only when it differs, so a module's
  traffic is bounded by its interval.

Not part of this: a channel for plugins themselves (`ranma.send_outer` /
`send_inner`, delivered as `user:<name>` on the other side), which a badge
on an inner pane reaching the outer's border would also need. Any program
across ssh can print an OSC, so that channel must only accept messages from
a pane that answered the hello, and it needs an allowlist of event names on
the receiving side. It gets its own decision when it is wanted.

**A plugin message channel, upward only first** (2026-10-13, proposed, c325).
Modules now cross levels; nothing else a plugin makes does. A badge on an
inner pane (notify, agents, kizuna, watch) never reaches the outer, which
sees one `ssh vps` pane, and `ranma.emit` stays inside one server.
Proposed:

- **What can actually forge a message.** While an inner ranma runs in a
  pane, nothing else can write to that pane's output: the inner is a
  terminal emulator, and programs in *its* panes reach the outer only as
  cells it draws, never as raw OSCs. The exposure is the time when no inner
  runs there (before it starts, after it detaches or exits): then any
  program across ssh can print the OSC, a fake `51377;?` included. So
  "answered the hello" alone proves nothing. The outer must also know an
  inner is attached now. The rule: a pane is a **live inner** from its first
  report after a hello answer until the inner says goodbye (`51377;bye`,
  sent by its client on detach and exit), the pane's foreground program
  changes, or no report arrives for a minute (reports carry a heartbeat for
  that). A message from any pane that is not a live inner is dropped,
  silently and whole.
- **The receiver opts in by name.** `ranma.accept("agent_done")` in the
  outer's config, and only accepted names are delivered, as
  `user:agent_done` with `e.from` set to the holder pane and the inner's
  host. A name nobody accepted is dropped. So a remote box can fire nothing
  local that the local config did not ask for, and the remote side is
  exactly as trusted as a command typed into that pane would be. The data is
  JSON, at most 4 KiB a message and 20 messages a second a pane. Handlers
  treat it as data: CONFIG.md says so beside `ranma.accept`.
- **Sending:** `ranma.send_outer(name, data)` on the inner. It writes
  `51377;emit;<json>` out of its client only when the client's hello found
  an outer ranma, so a plain terminal never sees it. A chain forwards
  upward only if each level accepts the name and re-sends it, so no message
  skips a level's decision.
- **Badges ride the report**, not the channel. The report gains `badges`:
  the inner's pane badges, deduplicated by text with a count, under 1 KiB
  (dropped before the modules are, the workspaces staying last). The outer
  draws them on the holder pane's border label after its own. That is
  display only, with nothing to accept, and it inherits the report's
  protocol rules.
- **`send_inner` is left out.** Downward means the outer writing an OSC
  into the inner client's input, which the client reads through crossterm,
  and an unasked OSC there is typed into the focused pane as Alt+`]` and
  keys. That is the same wall `theme_colors` hit. It needs the client to
  split OSCs out of its input ahead of crossterm, which is a reader of its
  own and its own decision. What a plugin on the inner most wants from the
  outer (clipboard, desktop focus, whether its pane is visible) already
  comes down as focus events, OSC 52, and the hello's fields.

### Pasting files into a pane that runs ssh

**Decided 2026-10-05; widened from images to any file 2026-10-06.** A program on the far side of an `ssh` (an AI
coding agent on the PC or the VPS, say) cannot see an image on this
machine, nor a zip or an HTML page on it. Its own image paste reads the
clipboard of the machine it runs on, which has none, and a pasted path names
a file that is not there. With ranma
started from every interactive shell, every way of reaching it goes through a
ranma on the machine with the clipboard:

```
work (WSL2)                   PC (kitty)              VPS
 ranma ─ pane: ssh pc ──────▶ ranma ─ pane: ssh vps ─▶ ranma ─ claude
```

The ranma holding the clipboard knows when the focused pane's foreground
program is `ssh`, and where it connects (`Pane::ssh_host`, already used for
workspace names). So it copies the file over first and types the far path, and
the far program receives a path, which it already handles.

**The two triggers:**

1. **`paste_image`**, an action (`leader v` by default; no key outside WM mode
   by default, since `alt+v` would be taken from every program). ranma reads the
   clipboard itself: the files copied in a file manager (`text/uri-list`, or
   Windows' file drop list) when it holds any, else its image. The name stays
   for the configs that bind it. It has to be an action, not the terminal's paste:
   Windows Terminal takes `Ctrl+V` and `Ctrl+Shift+V` for itself, and a
   terminal's paste carries text, so a clipboard holding only an image (a
   screenshot) gives ranma no paste event to work with. With an `ssh` pane focused, each file is uploaded
   and the far paths typed, separated by spaces. With anything else, the local
   paths are typed, so the action is useful without ssh too.
2. **A bracketed paste whose whole text is paths of files on this machine**,
   into a pane running `ssh`: a file dragged onto the terminal (which arrives
   as a paste, the same event as `Ctrl+V`), or a path copied as text. Every
   word, or every line, must be one absolute path (plain, quoted, escaped or
   `file://`) of an existing regular file; a line that is one path with spaces
   in it, as a file manager copies it, counts as one. Text that merely contains
   a path is untouched. Under WSL a Windows path (`C:\Users\...`) counts too,
   after `wslpath`. This is how the chain works: the work ranma types
   `/tmp/ranma-paste-1000/HASH/NAME` into `ssh pc`, the PC ranma receives it as a
   paste into `ssh vps` and uploads again. Nothing on the PC needs to know it
   came from Windows.

   Until 2026-10-06 only image extensions counted, to leave a path meant for
   the far side alone. That guard cost more than it saved: a path pasted into
   an ssh pane is uploaded only when this machine has that exact file, and a
   dragged zip or HTML page is exactly what the program across needs and
   cannot otherwise get. Copy a far path from the far side's own screen, or
   turn `paste.upload` off.

**Nested, `paste_image` belongs to the outermost ranma.** With
`nested = "auto"` every key goes to the innermost ranma, so `leader v` typed
at work reaches the PC's ranma, whose clipboard is the wrong one. A ranma
with a ranma around it (`bar_yielded`) runs no clipboard command: it sends
`ESC ] 51377 ; paste-image BEL` out over the private OSC the nested bar
already uses, and the ranma around it does the same, up to the outermost.
That one reads its clipboard and uploads into the pane the request came
from. The path then travels back down as a paste, and each level uploads it
again where its focused pane runs ssh, which is trigger 2. A request is heard
only from a pane that runs a ranma and that a key was passed to in the last
two seconds. Without that check, any program printing the sequence would be
sent the clipboard's image.

This is not the input guessing that the tuios cluster warns against. Whether
something *is* a paste is still decided only by bracketed paste. The rule
looks only at what a paste already marked as one contains, under three
conditions that must all hold. It is on by default (`paste.upload`), since
it changes nothing a program across ssh could have used: the path it would
have received names nothing there. It is also skipped when the pane is
marked for synchronized input, where the paste would go to several panes.

**Reading the clipboard** is picked when the action runs. Files come first:
a file manager's copy can carry a thumbnail as well, and the file is what was
meant. A `text/uri-list` of only `http` links (a browser's "copy image") is
not files, and its image is read instead.

| Where the server runs | Files | Image |
| --- | --- | --- |
| WSL (`WSL_DISTRO_NAME` set, or a kernel release naming Microsoft) | `[Windows.Forms.Clipboard]::GetFileDropList()`, each path through `wslpath` | `GetImage()`, saved as PNG |
| Wayland (`WAYLAND_DISPLAY`) | `wl-paste --list-types`, then `--type text/uri-list` | `wl-paste --no-newline --type image/png` |
| X11 (`DISPLAY`) | `xclip -selection clipboard -t TARGETS -o`, then `-t text/uri-list` | `xclip ... -t image/png -o` |
| anything else | none | `paste.image_command`, or an error naming that setting |

Under WSL both go through one `powershell.exe -NoProfile -STA -Command`;
WSLg's Wayland clipboard bridge carries text reliably and images not, so it
is not used. `paste.image_command` overrides the table and reads only an
image (macOS's `pngpaste -` is the obvious use). The server takes the variables from the environment of the terminal that
started it, which is the desktop's, since that is where shells start.
WSL is the exception that proves the environment is not enough: when WSL
boots its default user through `login`, the first shell, and so the server it
starts, gets a scrubbed environment with no `WSL_*` in it, and every terminal
opened later attaches to that server. Windows interop works there regardless,
so WSL is also recognised by `/proc/sys/kernel/osrelease`.

**Reaching Windows from a server that outlived its window** (2026-10-27,
`src/wslinterop.rs`). A Linux process starts a `.exe` through the socket
`$WSL_INTEROP` names, `/run/WSL/<pid>_interop`, where `<pid>` is the `/init`
relay of one terminal window's WSL session; the socket goes when the window
closes. A server outlives its window, so the variable it inherited soon names
nothing, and every `.exe` it or its panes start waits ten seconds and fails
with `UtilAcceptVsock: accept4 failed 110`: `paste_image`, but also nvim's
clipboard, `code`, `explorer.exe`. So every program the server starts (panes,
the clipboard reader, `ranma.spawn` jobs, the bar's `exec` modules, pipes,
the link opener) is given a socket that works now: the one the last attached
client sent in its hello (its window is open, by being attached), else the
server's own if it is still there, else the newest live session socket in
`/run/WSL`. A client reached over SSH has no `WSL_INTEROP` to send, which is
why the scan is there at all. The boot sessions' `1_interop` and `2_interop`
never go away, but on WSL 2 they fail the same way, and a `connect` succeeds on
every one of them dead or alive; only running a program tells, at ten seconds
a dead try, so they are never picked and nothing is probed. A socket counts as
live when its relay's pid is. With no window open there is nothing to give,
the inherited value stays, and the failure says to open one instead of
repeating WSL's words. A shell already running keeps the variable it started
with: only panes opened after the fix get a fresh one.

**Uploading with the pane's own ssh, not scp.** `ssh_host` strips the user, port
and options, and `scp` spells some of them differently (`-P`, not `-p`). So the
upload runs the foreground `ssh`'s own argv, cut after the destination, with a
remote command in place of a shell. `-o BatchMode=yes` and
`-o ClearAllForwardings=yes` go first, because ssh keeps the first value an
option is given, so the session's own `-o`s cannot undo them; the session's
`-t`, `-N` and `-f` are taken out of its flags (a tty would mangle the
image, no command would upload nothing, and the background would answer
nothing), and `-T` is added. The forwards are cleared because the session
already holds their ports:

```sh
d="${TMPDIR:-/tmp}/ranma-paste-$(id -u)"; mkdir -p -m 700 "$d" && [ -O "$d" ] \
  && mkdir -p "$d/HASH" && cat > "$d/HASH/NAME" && printf %s "$d/HASH/NAME"
```

Its stdout is the path to type, absolute because the far program may not
expand `~`. The `sh -c` is there because the login shell on the far side may
not be a POSIX one, and `[ -O "$d" ]` refuses a directory somebody else made
first under that predictable name. A `ControlMaster` in the user's ssh config
makes it reuse the open connection; without one it is a fresh login, which
`BatchMode` makes fail fast instead of asking for a password on a screen
ranma owns. `HASH` is the file's contents hashed, so pasting the same file
twice replaces one copy instead of adding another, and every machine of a
chain calls it the same. `NAME` is the file's own name, so the program across
sees `report.html`, not a number; letters of any script, digits and `._+-`
are kept and anything else becomes `_`, which makes it safe inside the
remote command and a plain word when typed (a clipboard image is
`clipboard.png`). A clipboard image's local copy goes in the same kind of
directory, so the chain's paths look alike on every machine. Local paths
typed as they are get quoted only when they need it.

The upload is a second connection beside the pane's, so it can fail where
the pane's session did not, for example when a ProxyJump's tunnel is
reconnecting. ssh's own failure (exit 255) is retried once after a second,
and the toast names the host and gives ssh's last two lines: behind a jump
the last one is only "Connection closed by UNKNOWN port 65535", with the
reason on the line before it.

**Never blocking.** The upload runs on its own thread, never on the render or
PTY path, with a toast and a progress bar for as long as it runs (`uploading
to vps`; "A transfer shows how far it has got"). Esc cancels; 30 seconds
times out. Either way, and on any failure, the original paste text is typed
(nothing, for `paste_image`) and a toast says why. A file over 50 MB, or a
folder (it would need packing, and the far side unpacking), fails the whole
paste before anything is sent. An upgrade does not carry an upload in
flight: the original text is typed before the handover.

**An upload holds up only its own pane** (2026-12-17). The path goes into
the pane the paste or `paste_image` was for, wherever the focus is when it
arrives. Only what would be typed into that pane meanwhile is held, and is
sent after the path, so nothing lands before it: keys and pastes with the
typing there, and keys passed to a ranma running in it, since they go down
the same stream. Everything else goes on: other panes, other workspaces, the
leader, WM mode and global binds. Esc cancels only when it is typed into that
pane; in another it is that pane's (vim's). What was held goes, after the
path, to the pane it was typed for, even with the focus elsewhere by then.
Each pane has one upload at a time, so two panes can upload at once, each
with its own toast and bar. Until then every key and paste waited for the
upload wherever it was typed, so the screen could not even change
workspace, and a second paste elsewhere was refused and lost.

The which-key hint lists `v paste image` under history. Its fixtures left it
out until the defaults were redrawn on 2026-10-09; they include it now.

**The phone** (2026-12-11, c524). Termux has no clipboard of files, so the
phone's ranma has no `paste_image` backend of its own; it has Android's file
picker instead, through `termux-storage-get`. Decided: `paste.image_command`
may answer with the protocol the macOS pasteboard script already speaks, a
`files` line and then absolute paths, and the phone's config points it at a
script around the picker (CONFIG.md, "Picking a file on Android"). Chosen over
a built-in Android backend, which would put guesses about an Android API
(when its copy is done, what to name a file it hands back without a name)
inside ranma, and over an uploading `pane:paste` for plugins, which would
give Lua the power to send local files to a far side and needs its own
decision. The command gets its own 5 minutes (`PICK_TIMEOUT`), since a person
browses in a picker, and the upload its usual 30 seconds after it; the
platforms' own readers keep one 30 seconds for the whole paste. PNG starts
with `\x89PNG`, so it cannot be taken for a `files` line, and a relative
path is refused rather than read against ranma's directory. Before this
(the bare phone, attached to the VPS with no ranma of its own) nothing could
upload from the phone at all.

### A mobile view, from scriptable pieces

**Decided 2026-09-29** (brief `doc/briefs/done/MOBILE_VIEW.md`,
handoff `doc/handoffs/done/MOBILE_VIEW_MOCK.txt`). A phone or a tablet in Termux
attaches over SSH to the ranma already running on the PC or the VPS. It ran no
ranma of its own when this was decided: a native Android build would fight
Android's killer of background processes for the one thing the server is for.
Since 2026-10-18 ranma builds in Termux ("Linux and macOS, not native
Windows"), and a phone may start its own, with the desk's ranma in a pane over
SSH; the plugin then reads `ranma.client().outer` (below).

**ranma has no mobile mode.** The mobile view is a *profile* the user's
`init.lua` switches to, built from pieces that each work on the desktop too:

- **Client facts.** The client sends `mobile` in its hello, from
  `RANMA_MOBILE=1` (set on the phone with `SetEnv` in Termux's SSH config; the
  far sshd must `AcceptEnv RANMA_*`) or `ranma attach --mobile`. Lua reads the
  driver's facts with `ranma.client()` and hears them change in `driver_change`.
  `outer` (2026-10-08) says a ranma runs around the driver, from the same
  answer the nested bar uses, so a profile can follow nesting. It is a fact
  of the attach, not of the server, which is why it is here and not something
  `init.lua` could test at load.
- **Profiles.** `ranma.profile(name, { set, bar, toolbars })` declares
  overrides; `ranma.use_profile(name)` applies one over the base configuration
  and `ranma.use_profile(nil)` goes back to it exactly. A profile is an overlay,
  never an edit of the base, so reverting cannot drift. Since 2026-10-11 a
  profile may carry `theme` keys too (c236, for zen.ranma): the frame
  (`bar.position`, `border.style`, `gaps`) is theme, read at load, so `set`
  could empty the bar but not take its row away. Each profile's theme is
  built and checked at load (over `settings.toml`'s `[theme]`, as one more
  layer), and switching swaps the whole theme, as it swaps the settings.
- **Profiles are declared at load and read at run time** (2026-11-05, for
  profiles.ranma, a picker over them). `ranma.profile` stays loading-only:
  a profile is checked as strictly as the base when `init.lua` loads, so a
  typo is a config error and not a surprise at the first switch, and one
  declared later could not be. What a plugin needed was to *see* them:
  `ranma.profiles()` lists every one, with the fields as declared (the bar's
  shorthands written out, so a plugin reads one shape) rather than as
  applied, since what a profile *changes* is what a picker shows. Each
  carries the file and line of the `ranma.profile` call, because a plugin
  that keeps profiles as files must tell its own from those of `init.lua`
  and other plugins, and never rewrite another's. A second declaration of
  a name replaces the first, silently, as a later `ranma.set` does:
  mobile.ranma's docs already tell users to replace its `mobile`, so a
  warning would fire on the case that was asked for; the `source` says
  whose won. `profile_change` (`profile`, `previous`) fires on every real
  change, a reload that drops the profile in use included, and not on a
  switch to the profile already in use.
- **A profile's setup is one more layer** (2026-11-05). The overlay could
  reach only `set`, `bar`, `titlebar`, `toolbars` and theme keys, so a
  profile could not be another theme or change a bind. Two additions:
  `theme = { base = "name" }`, built at load over that file instead of the
  one in use, which stays an overlay; and `setup`, a function that changes
  anything `init.lua` can. `setup` is not run on the live configuration,
  because arbitrary Lua has no undo: leaving the profile could not give back
  what `init.lua` set, which is the drift the overlay exists to prevent.
  It runs instead **inside a load made for the profile**, last, after
  `init.lua` and `settings.toml` (so a theme it sets wins over one
  `choose_theme` saved, and the settings panel goes on showing the file's
  values). A switch to or from such a profile is a reload, and leaving one is
  a load without it, so going back is exact because every load is a fresh
  Lua state. The cost, timers, badges, watches and plugin screens starting
  over, lands only on the profiles that ask for it: every other switch is
  still an overlay. **No confirm before such a switch**, though one was
  weighed: panes and their programs survive a reload, saving `init.lua`
  already pays the same cost unasked, the switches hooks make (mobile.ranma's
  on `driver_change`) have nobody to ask, and switching back undoes it. A
  toast says the switch reloaded, so a plugin screen that closed is not taken
  for a bug. If a plugin ever holds state a reload would lose, the answer is
  a way for it to say so, not a question on every switch. The owner named it
  `exec` at first; `exec` is ranma's word for a shell command, so it is
  `setup`, Neovim's (and hako's) for the same thing.
- **Toolbars**: named rows of buttons, each a label and an action or a Lua
  function, `top`, `bottom` or `beside` the bar, `normal` or `large`.
- **`send <keys>` and latching modifiers** (`latch ctrl`): what Gboard cannot
  type, without the leader.
- **A `leader` action** (2026-10-05): the leader as a button. The default
  touch toolbar had `latch ctrl` in that slot, but Termux's extra-keys row
  already shows Ctrl on every screen, and typing `ctrl+b` with it is two taps
  across two rows for the one key every WM action starts with. The button is
  a toggle: tapped in WM mode it leaves, where the key pressed again would
  send the leader to the program, because a toolbar face that cannot undo
  itself is a trap on a touch screen. `send_leader` still sends it. `latch
  ctrl` stays an action, for a terminal without Termux's row.
- **A latch goes with the next tap too** (2026-12-18, c532). Latches were
  for keys only, so a phone could make no ctrl+click, and openpath's
  ctrl+right-click list, the one way to `download_here`, was out of reach.
  Now a held latch is added to the next press in a pane's text, and let go
  of after it, as after a key. Only a press in a pane's text takes it: the
  tap on the toolbar's next button, the bar or a border must not spend a
  latch meant for the pane. The press's drags and release carry what it
  took, so a program sees one ctrl+click rather than a ctrl press and a
  plain release. Outside WM mode only, like the latches' keys. Chosen over
  a `right_click` latch or a touch-only gesture: ctrl+click is what
  openpath, programs and a ranma inside already understand, and the
  outer ranma's SGR encoding carries the modifier to the inner one for
  free.
- **A `keyboard` action** (2026-10-13): a button that opens the phone's
  keyboard, in the default touch toolbar's slot that was `send esc` (Termux's
  extra-keys row has Esc, as it has Ctrl). Termux shows its keyboard for a tap
  on the terminal only when no mouse tracking is on, and ranma always tracks
  the mouse, so a tap on a pane opened nothing. There is no escape sequence
  that asks Termux for the keyboard, and the phone runs no ranma that could,
  so the action works the check instead: it turns mouse reporting off for
  1.5 s, or until a key arrives. Termux decides at `onSingleTapConfirmed`,
  300 ms after the touch began, while the tap's click reached ranma at the
  finger's lift, so the reporting is usually off before the same tap is
  judged and that tap opens the keyboard; on a slow link the next tap does.
  Every terminal on the server stops reporting for that moment, since mouse
  modes go out to all of them alike; a moment is the cost.
- **`layout = "monocle"`** with a **`pane_strip`**: one pane on screen, the
  others as tabs.
- **Large** bar, toolbars and pickers; a picker at large size is a **sheet**
  rising from the toolbar.
- **`pane_menu`** (there is no right click on a touch screen) and a
  **`workspace_switcher`**.

What gives way as the screen gets shorter (Gboard takes half of it) is decided
by one pure function of the driver's size, in the handoff's order: the strip
folds into the bar, the bar goes to normal size, the pane border goes, the
toolbar goes to normal size, the toolbar hides. The toolbar gives way last,
because the keyboard is open exactly when Esc and Ctrl are needed.

**With several terminals on one server** (see that section) there is still one
screen, so:

1. **The profile follows the driver**, as the size, colours and title do.
   `mobile` is one more fact the driver supplies. While the phone drives, the
   PC's terminal shows the phone's screen in its corner; typing on the PC takes it
   back. Drawing each client its own view would be two screens, the copy the
   non-goals refuse.
2. **A peek changes nothing.** A phone that joins sees the desk's screen,
   clipped, until it types or taps.
3. **The click that takes the drive does nothing else.** Its position was read
   off the screen as it was before the resize (and now before a profile change),
   so passing it on would land it on whatever is there afterwards. The press is
   swallowed with the drag and release that follow it. Keys and pastes have no
   position and go through. This was already wrong in the several-terminals
   change, for any two sizes.
4. **A latched modifier belongs to the terminal that latched it** and is cleared
   when another one drives: the PC's next key is never sent with the phone's
   Ctrl.
5. **Sheets close when the drive moves to another profile**, since they are laid
   out for the other screen. A driver change within one profile keeps them.
6. An upgrade carries `mobile` in each client's hello (defaulted, so an older
   handover reads). Latches and the pressed button are not carried, and the
   profile is derived again by firing `driver_change` after the restore.

Where it departs from the handoff: its example hook was `client_attach`, which
with several terminals is the wrong moment, because attaching changes no screen
and driving does. It is `driver_change`. Its `ranma.profile(name)` to switch is
`ranma.use_profile(name)`, so declaring and switching are not one overloaded
call. The labels follow the handoff's own corrections: `⊞` for the workspace
switcher, since `⧉` is already the bar's mode slot, and `+`, since `＋` is two
cells.

The handoff says the bar "in normal mode starts with a dim `⧉`", and draws
every bar that way. It does not: `mode` shows `⧉` only while keys go to a
ranma inside the focused pane, and nothing otherwise; the mock was drawn from
a nested screen. So ranma's mobile bar starts where the mock's workspaces do,
and the tests pin the mock's rows from there (`app::tests`, "the_phone_*").
Where the handoff gives the thresholds of what gives way (30, 24, 20, 12 and
8 rows), they were measured with everything stacked on a phone; a toolbar
beside the bar takes no rows, so it counts its rows back
(`chrome::plan`), which is what makes the landscape mock come out as drawn. The
filtered workspace switcher in the mock offers `new workspace: ai` while
`3:ai` exists; ranma offers a new one only for a name no workspace has, as
the session switcher does for sessions. And a sheet open on the phone closes
when the desk takes the screen, since it changes profile; a second phone
driving keeps it.

**A profile's layout wins over a workspace's own** (2026-10-15). The phone
showed three tiled panes on 39 columns with `profile = "mobile"` in use:
workspace 1 had been pinned to `master` with `workspace_layout`, and the pin
was only ever weighed against the `layout` setting, which is all a profile's
`set` changed. Nobody had decided between the two. The profile wins, because
it describes the screen and the pin describes a workspace at the desk: a
layout chosen for 200 columns is not a preference that should survive 39. The
pin is not cleared, only outranked (`Config::layout_for`: the profile's, else
the workspace's, else the setting), so the desk gets it back on its next key,
and a `workspace_layout` run under the profile records a pin for later and
says so rather than appearing to fail. `ranma.state().own_layout` is false
while outranked, since `layout` beside it is then not the workspace's own. A
profile that names no layout outranks nothing.

**The mobile view becomes a plugin ranma carries** (2026-10-15). "No mobile
mode" above meant no mode in Rust, and that holds. But in use there is a
mobile mode: `--mobile`, `RANMA_MOBILE` and the man page all said "the mobile
profile applies", and it did not apply until the user pasted a `driver_change`
hook into their own `init.lua`. The defaults defined the view and left it
unused, so every phone needed the same five lines copied in, and a copied
block goes stale when the defaults change. So the touch toolbar, the `mobile`
profile and the hook that follows the driver moved out of `assets/init.lua`
into [mobile.ranma](https://github.com/masshirodev/mobile.ranma):

- **Cloned by hako, declared by the default setup** (`hako::DEFAULT_SETUP`,
  `{ "masshirodev/mobile.ranma", install = true }`), not embedded in the
  binary. The first note of this decision said embedded, for working offline
  and updating with `./install.sh`; it was changed the same day, because an
  embedded copy is a second copy to keep in step and cannot be removed the way
  every other plugin is. As a declared spec, `{ "masshirodev/mobile.ranma",
  enabled = false }` in `lua/plugins/mobile.lua` merges over the default and
  `clean` deletes it. A clone made by the core, as hako's is, would sit under
  hako's *Not in spec* for anybody whose own `setup` does not name it, and
  come back on the next start after a `clean`. hako installs nothing declared
  without being asked, so it gained `install = true` for this: the one plugin
  nobody presses a key for at the desk. The network is needed once, as for
  hako itself, and the phone attaches to a server that has long since started.
  It installs **once**: when the clone has landed, hako's store (per machine,
  in the state directory, not beside the binary, which `install.sh` and a
  package manager replace) marks it, and from then on `x` on its row deletes
  it for good and `i` puts it back. Saying no needs no config edit, and a
  half-made clone never counts as installed (hako fe5de70).
- **Lua for what it chooses, Rust for what it draws.** The buttons, the
  profile's overrides and when to switch are the plugin's. Laying out faces,
  hit-testing taps, what gives way as the screen shortens (`toolbar`,
  `chrome::plan`, `app::touch`) and the touch actions stay in the core, because
  Lua never runs on the render path.
- **Its switch is its own option**, `mobile.follow` (on by default), read
  inside the hook each time it fires; not `plugin_manager`, which is hako's
  and would take every other plugin with it. The toolbar and profile stay
  defined with it off, for `profile mobile` by hand.
- **It leaves the profile only if it is still `mobile`.** The pasted hook
  went to `nil` whenever the desk drove, which took away a profile picked in
  the meantime (zen's). A phone taking the drive still replaces whatever is in
  use, as before: profiles do not stack.
- **Nested in the phone's own ranma, it only goes monocle** (2026-10-18). The
  phone's ranma is mobile too and draws the touch toolbar; the desk's, in its
  pane, drew one more under it. With `ranma.client().outer` set it uses
  `mobile_nested` instead, the monocle layout alone: the bar is the outer's
  already. The outer's buttons act where the focus is: see "A toolbar acts
  where the focus is" below.
- **The keyboard button is behind `ranma.has("action.keyboard")`**, a
  capability added for it, since the plugin is loaded into the latest release
  by its CI and the `keyboard` action came after 0.3.0. Without it, the slot
  sends Esc.
- **`--dump-config` no longer prints the touch toolbar.** The reference for it
  is the plugin's header comment and README, as for any plugin;
  `assets/init.lua` keeps a paragraph saying where the view went and how to
  turn it off. A config that calls `require("hako").setup` itself declares its
  own plugins and adds the spec by hand (CONFIG.md, "A mobile view").

### Stack

Rust, for predictable latency without a GC, and for the emulator:

| Concern | Crate | Why |
| --- | --- | --- |
| Terminal emulation | `alacritty_terminal` | Years of VT edge cases already fixed; bounded scrollback. |
| PTYs | `alacritty_terminal::tty` + its `EventLoop` | The PTY layer and per-pane I/O thread Alacritty itself runs: bounded reads, a fair lock against the renderer, wakeup events. |
| Host terminal I/O | `crossterm` | Raw mode, input decoding, including the kitty keyboard protocol. |
| Drawing | `ratatui` | Cell-buffer diffing: only changed cells are written. |
| Config | `mlua` (Lua 5.4, vendored), `toml`, `serde` | |
| Config watching | `notify` | inotify on Linux: events, not polling. |

### Rendering rules

- **Draw on change, not on a timer.** Idle means zero frames (tuios #79).
- **Coalesce output.** When a pane floods (`cat bigfile`), render its latest state at
  the frame cap instead of every intermediate one.
- **One I/O thread per PTY** (alacritty_terminal's event loop), one UI thread. A
  pane's output never queues up in ranma: the I/O thread parses straight into the
  pane's grid, and the UI thread gets one coalesced wakeup per frame, however much
  arrived (tuios #159 is about the opposite: queues of undrawn output).
- **Control characters are drawn as blanks.** alacritty_terminal keeps a literal
  `\t` in the cell a tab starts from; sent to the host, it moves the cursor instead
  of drawing, and stale cells show through. Found by `scripts/smoke.sh`.
- **A cell's symbol is as wide as the cell** (2026-10-28, c399). A cell's
  character goes to the host with its zero-width marks, and a mark can widen
  it: `❤` + VS16 is one cell in alacritty_terminal and two to unicode-width,
  ratatui and the host. The host then draws everything after it in the run a
  column right of where ranma's buffer has it, and the cells the two disagree
  on are never rewritten, so stray text outlives the program's own full
  redraws and shows over other workspaces (concord's FxTwitter stats line,
  `❤️ 23.8K 👁️ 677.0K`). `fitted` drops a mark that would change the width
  the emulator gave the cell; the base character is drawn in text presentation.
- **VS16 emoji stay one cell** (2026-10-28, c400; tried and reverted the same
  day). Programs disagree on `❤️`: unicode-width and every ratatui program
  count two, glibc's `wcwidth` (U+2764 is 1, U+FE0F is 0) and everything laid
  out with it, zsh, readline, vim, less and Claude Code's renderer among them,
  count one. A terminal can only match one side; upstream alacritty_terminal
  chose `wcwidth`, and so does ranma. Two cells were tried, in a published fork
  of alacritty_terminal (`ranma-alacritty-terminal` 0.1.0), and every
  `wcwidth` program then drifted a column on such lines, which is most of
  what runs in a pane. So a ratatui program (concord) can still drift a column
  inside its own pane on a line with a VS16 emoji, as it does in Alacritty,
  Windows Terminal or any `wcwidth` terminal, until it repaints the line; the
  fix for that is on the program's side (laying out as the terminal does, or
  asking for grapheme widths with mode 2027 where a terminal offers it).
  `fitted` keeps it from reaching the host screen.
- **Unfocused panes can fade** (`panes.dim_unfocused`, 2026-09-29, from tuios):
  each cell's foreground is mixed toward its background in real RGB, resolved
  through the program's own palette changes and then the host's colours (asked
  once at startup), so it works with any palette instead of guessing one; a
  host that reports none gets the faint attribute. It costs a colour mix per
  cell of an unfocused pane *when that pane is drawn*, and drawing still
  happens only on change: two million lines flooding an unfocused pane took
  71-83 ticks of server CPU with it on or off, which is noise. Off by default.
- **A wide symbol gets an even pill** (2026-10-08; it was a no-break space,
  2026-10-07). `⧉` is drawn about two cells wide by kitty (over the space
  after it, `narrow_symbols`) and by Windows Terminal (whatever follows), its
  middle on the line after its own cell, so ` ⧉ ` sat half a cell right of
  the middle of its pill. The no-break space stopped kitty and not Windows
  Terminal, as a screenshot from work showed. The sign is now ` ⧉  `: one
  blank before, two after, and the wide glyph in the middle two cells. A
  terminal that drew it in one cell would put it half a cell left; none of
  those in use does. Module text from Lua or a command is the user's, and is
  left as written.
- Borders and gaps are cells; they are cheap and stay. Animations are not planned:
  a cell grid cannot animate smoothly, and they would spend the speed this project
  exists for.
- Updates come from a managed clone, not from where the binary was built
  (2026-10-08). The binary used to remember its build checkout's path, which
  broke silently when the checkout moved and loudly when a binary built on one
  machine was copied to another (`cd: /home/<you>/projects/ranma: No such file
  or directory` on a box with no such home). Now `ranma update` and `leader U`
  pull and install in `$XDG_DATA_HOME/ranma/repo`, cloned over HTTPS on first
  use, as `ai self-update` does with its own. Not under `~/.config`: that is
  often a dotfiles repository, and a clone does not belong in one.
  `RANMA_SOURCE_DIR` overrides it for one run; a variable, not a setting, so
  it is never left pointing at a branch.
- The managed clone follows upstream even when upstream's history was
  rewritten (2026-10-30). `main` was rewritten and force-pushed that day to
  take a name out of every commit, and every managed clone made before it
  failed each update from then on with git's "Not possible to fast-forward":
  `git pull --ff-only` was built into the binary, so `leader U` could not
  fetch its own fix. The clone is ranma's, only ever pulled into, so an
  update now fetches and fast-forwards, and when that cannot reach upstream
  it resets the clone to upstream, saying the commit it was on (the reflog
  keeps it). A clone with changes in its files is left alone and the update
  fails saying so. A `RANMA_SOURCE_DIR` checkout is the user's and still only
  fast-forwards. A binary from before this has the old pull and needs the
  clone reset by hand once (`git -C ~/.local/share/ranma/repo fetch && git -C
  ~/.local/share/ranma/repo reset --hard origin/main`), which the pinned
  issue on GitHub (#1) says. Merging the old history back into `main` would have
  let the old binaries fast-forward, and would have published the name
  again.
- An update is a toast, not a pane (2026-10-12). `leader U` used to open a
  floating pane running the pull and the build, which covered the work for
  minutes of cargo output nobody read. It now runs in the background, and a
  toast says the step and the time it has taken, with a spinner. **The
  spinner is the one animation ranma draws**, and it is allowed because it
  moves a character, not the layout: one toast's cells change every 120 ms,
  only while a job runs, and an idle ranma still draws nothing. Animations
  of panes, floats or toasts sliding stay out (see above). The job outlives
  the server that started it, in a way: `install.sh` ends with `ranma
  upgrade --all`, which exec's that very server, and the new image keeps no
  thread or pipe of the old one. So the job reports only through files in
  `~/.cache/ranma` (its log, its step, its exit status written last), and
  `update.running` names the server that started it and the job's pid. The
  server that comes back from the exec, the same pid and so still the job's
  parent, finds the job under its name and shows the toast again; no other
  server does. A failure keeps the log and the toast opens it. **One job at
  a time, across servers** (2026-12-17, card c529): the files and the
  checkout are shared, but each server only refused a second `leader U`
  while its own job ran, so a press in another terminal (or on a server
  the upgrade had exec'd, which does not own the job) wiped the record and
  started a second build in the same checkout. A start now refuses while
  `update.running` names a live pid, saying which server's it is, and
  claims the file with `create_new` before it spawns, so two at once
  cannot both win. A claim with no pid older than 30 seconds, or a dead
  pid, is left from a crash and does not block.
- A packaged binary leaves updates to its package (2026-10-11). Release
  builds and the AUR packages set `RANMA_PACKAGED` at build time, and such a
  ranma never checks its source: updating from a clone would install a second
  binary into `~/.cargo/bin` beside pacman's, need cargo on a machine that
  installed a binary to avoid it, and announce every commit on `main` to
  someone who chose releases. `ranma update` and `leader U` say where it came
  from instead. A compile-time marker, not a setting, because what installed a
  binary is a fact about the binary. Releases themselves: `doc/RELEASING.md`.
- One binary per architecture, every channel (2026-10-12). The tarball, the
  `.deb` and `.rpm`, the apt and dnf repositories, `install.sh`, `cargo
  binstall`, npm, the Homebrew tap and the AUR's `ranma-bin` all ship the file `release.yml`
  linked on ubuntu-22.04, so a bug report from any of them is about the same
  build, and each channel costs packaging, not a build of its own. The
  exceptions build from source because that is what they are: `ranma-git`,
  `cargo install`, and Nix (nixpkgs builds everything itself). Termux gets
  a release binary too (2026-10-20), cross-built with the Android NDK for
  API 24 and shipped as a tarball that `install.sh` puts in `$PREFIX`: one
  more target, not a channel, so no Termux package and no repository for one
  (termux-packages takes projects it already knows, as homebrew-core does). The
  repositories are on GitHub Pages, rebuilt whole from the last three
  releases on each tag, so there is no branch of old binaries to keep and
  nothing to run besides GitHub. Distributions' own archives (Debian, Fedora,
  nixpkgs) are left to packagers who ask: each wants a maintainer who stays.
  A crate from crates.io and a Nix build mark themselves packaged too
  (`build.rs`), so neither offers to update from a clone.
- Linux and macOS, not native Windows (2026-10-12). macOS is a Unix with
  PTYs, Unix sockets, `setsid` and SIGWINCH, and every crate in the stack
  supports it; what is Linux-only is `/proc` (the foreground program, a
  pane's directory, the cpu and mem modules), `pidfd_open` (watching an
  adopted child across an upgrade) and a few defaults (`xdg-open`, the
  clipboard). Those go behind one `src/os/` module with a Linux and a macOS
  half, so nothing else reads `/proc`. Its surface is per question, not per
  file (`program_name`, `command_line`, `cwd`, `foreground_group`,
  `pid_alive`, `read_cpu`/`read_mem`, `kernel_release`, `running_binary`,
  `child_exit_fd`), so the macOS half answers the same questions from
  libproc, sysctl and kqueue without callers knowing. The paths and
  defaults are decided too (2026-10-13). **Directories follow XDG on both**:
  `$XDG_CONFIG_HOME` (and the cache, data and state ones) when absolute,
  else `~/.config`, `~/.cache`, `~/.local/share`, `~/.local/state`, never
  `~/Library`. A dotfiles repository puts `~/.config/ranma` there, the docs
  name those paths, and on Linux it is what `dirs` answered. **Sockets fit
  `sun_path`** (104 bytes on macOS, 108 on Linux): a runtime or temporary
  directory with no room for `ranma/<32 bytes>.sock` is passed over for
  `/tmp`, since macOS has no `$XDG_RUNTIME_DIR` and its `$TMPDIR` is a long
  `/var/folders/...` path. **Links open with `open`**, which returns at once
  and needs no `setsid` (macOS has no `setsid` command). **The clipboard is
  the pasteboard through `osascript -l JavaScript`**: files copied in
  Finder as their paths, else the image (PNG, or TIFF converted), like
  WSL's PowerShell reader. `pngpaste` would read images only, and is one
  more thing to install. Native Windows would be a port of the
  model itself: no process groups to name the foreground program, no `exec`
  to hand a server's panes to a new build, ConPTY eating escapes, and a
  config that assumes `sh`. The people who want a terminal window manager on
  Windows are already in WSL2, which works, so the port would buy little.
  Packages follow: Homebrew (Linux and macOS), no Scoop or winget.
  **Android (Termux) takes the Linux half** (2026-10-17): it is Linux with
  its own `target_os`, the same `/proc` for the user's own processes and the
  same 108-byte `sun_path`. Three things differ. Its kernels can predate
  `pidfd_open` (5.3; tablets ship 4.14), so `child_exit_fd` falls back to a
  pipe whose write end a thread closes once `waitid(WEXITED | WNOWAIT)` sees
  the exit: readable for good, as a pidfd is, and the child left for the
  `waitpid` that reaps it. And SELinux keeps `/proc/stat` from apps, so the
  cpu module is empty there, which `read_cpu` already answers with `None`.
  And alacritty's event loop waits for a child's exit after an `EIO` from
  the master only under `target_os = "linux"`: on Android it ends the loop
  first, no exit is reported, and the pane stays with its program gone. The
  pane's reader turns that `EIO` into `WouldBlock` there, so the loop goes on
  to the exit as on Linux.
  Everything else is already in Termux: `$TMPDIR` is short enough for a
  socket, `xdg-open` is `termux-open`, `setsid` is there, and the terminal
  app takes OSC 52 for copies. `paste_image` has no backend of its own, since
  Termux's clipboard command reads text only; `paste.image_command` with a
  script around Android's picker stands in (c524, "The phone" above).
- Gaps are whole cells, never fractions (2026-10-08): a terminal cannot start a
  pane's grid part of a cell over, so `0.5` could only be rounded to something
  the file does not say. What a fraction was usually wanted for is a side on its
  own: `outer_top` and its three siblings override one side of their axis, and
  unset follow it, so themes with only the two axes look as before.
- An axis set in a layer takes back the sides set below it (2026-11-06): a
  theme, a profile's `theme` or settings.toml that sets `outer_vertical` sets
  the top and bottom both, unless that same layer names a side. Before, kanna
  (`outer_vertical = 0`) over sumi (`outer_bottom = 1`) kept a blank row under
  the panes, and "Outer gap, ends" in the settings panel showed 0 and could
  not remove it: the side was in a file the panel does not write. Read as a
  sentence, `outer_vertical = 0` says "no gap at the ends", and the layer that
  says it last is the one meant.

**A followed module's click is the inner's** (2026-10-14). Clicks staying
local made the followed modules lie on a click: with the VPS's ranma
focused, the bar said `◆ 6` and `▸ 2 ports` (the VPS's), and a click opened
the desk's docker and the desk's ports, both empty. A plugin cannot fix it
from the outer side: the ports a pane serves exist only in the ranma whose
pane printed them. Decided (2026-10-14, revised the same day):

- **The click is one bracketed paste, not keys.** The first cut typed the
  inner's outer leader, its palette key, `module_click <name>` and Enter,
  as a workspace click does. Keys land in whatever has the keyboard there:
  over an open modal the line was typed into it, visibly. The inner's
  client reads its terminal through crossterm, which turns a bracketed
  paste into one event, so the outer writes `ESC[200~ranma-click <token>
  <name>ESC[201~` and the inner takes it at the top of its input, before
  the settings panel, a plugin's screen, a picker or a mode. Nothing is
  drawn and nothing open there changes. A chain needs nothing from the
  outer but the first level: the inner runs the click like `module_click`,
  passing it on if its own value follows a ranma further in.
- **The token is what makes a paste a click.** Each server makes a random
  token at start and sends it only in its report, which goes out of its
  client to the ranma around it; programs in its panes reach that ranma
  only as cells it draws, so none can read it. A paste whose words are not
  exactly `ranma-click`, this token and one name is pasted as text, so a
  user pasting the words, or a guess, does nothing.
- **The inner says what it clicks.** The report gains `clicks` (its placed
  modules with an `on_click`) and `click_token`. The outer sends only for a
  module the ranma in the focused pane reports *and* lists in `clicks`;
  otherwise its own `on_click` runs, as before: an `"own"` module, a module
  with no click on the far side, an older inner. No protocol bump: both
  fields are skipped by an outer that does not know them.
- **Only the click's target crosses**, never data a handler reads: the
  inner's `on_click` gets nothing from the outer but the module's name,
  which the outer's own bar already drew.
- **Still not a plugin channel.** `module_click` is a click, from a bind, a
  script or the outer alike; the channel above stays its own decision. Its
  paste could carry more than a click, which is exactly why it carries one
  fixed word and a name, and nothing else. (Widened once, on purpose and by
  the same rules, for toolbar buttons: the next section.)

**A toolbar acts where the focus is** (2026-10-18, c369). Since a phone can
run its own ranma (Termux), the desk's ranma sits in one of its panes, and
mobile.ranma leaves the touch toolbar to the phone's. Its buttons then moved
the phone's focus and opened the phone's panes, while the screen was the
desk's: the toolbar could not drive the ranma you were looking at. Decided:

- **The buttons follow the focus.** While the focused pane holds a ranma that
  takes them, a button runs its action there, and each level passes it on
  (`run_toolbar_action`), so it reaches the innermost ranma on the focus
  path, as a followed module's value comes from there. A `toolbar_target`
  action pins them here (`here`) or lets them follow again (`follow`, the
  default); a button for it says `inner` or `here`. Following was chosen
  over a level picked by hand, because the pane you are looking at is almost
  always the ranma you mean, and an override covers the rest.
- **The same channel, a second word.** `ranma-action <token> <action>`, a
  bracketed paste with the click's token, taken at the top of the inner's
  input, before any modal: nothing is typed, nothing can forge it. The
  report gains `actions`, the names the inner takes; an outer sends only
  those, and an inner that lists none (older) leaves the buttons here.
- **An allowlist, checked on both sides** (`action::FORWARDED`): the actions
  a thumb uses on panes and workspaces, `leader` and `exit_mode`. Never
  `exec`, `module_click`, `profile`, `toolbar`, `reload_config`, `quit` or a
  Lua function. The inner parses the paste and runs it only when its own list
  names it, so even an outer that lists more cannot make it run a command;
  what a toolbar paste carries stays a toolbar's, not a plugin channel's.
  `keyboard` stays out because the terminal whose mouse it turns off is
  this one's; `send` and `latch` because their keys reach the inner through
  the pane already.
- **A forwarded face shows the inner's state** as far as the report tells
  it: `leader` is active while the inner is in WM mode, and nothing is
  disabled for this side's reasons (`focus next` with one pane here). The
  inner's other toggles (fullscreen, sync) are not reported, and draw plain.

### Opening a far file here

**Decided 2026-10-23.** The reverse of pasting files over ssh. A picture on
the VPS, named on its screen, cannot be opened there: openpath's ctrl+click
ran `xdg-open` on a machine with no screen. The click reaches the VPS's
ranma (its text is the inner's, see "ranma inside ranma"), which knows the
file but not the screen; the PC's ranma knows the screen and the pane's
`ssh`, but not the file. So the inner one asks and the outer one fetches:

- `ranma.open_here(path)` in a ranma with a ranma around it sends
  `open-here;<hex path>` over the nested OSC (hex, so no byte of a path can
  end the sequence). The outer runs the pane's `ssh` argv cut as an upload
  cuts it (`paste::upload_argv`) with `cat -- 'PATH'` as the remote
  command, keeps the bytes under `$TMPDIR/ranma-open-UID/HASH/NAME`
  (`paste::private_dir`, the same ownership check), and opens them with
  `xdg-open`. A middle ranma fetches, then asks on up with its own copy.
- Nested protocol 3 is the version that takes it (`OPEN_HERE_SINCE`): an
  inner under an older outer says so instead of sending what would be
  dropped.

**The guard is the point.** Anything a program on the far machine prints
reaches the outer ranma, so a request alone would let a compromised server
open files on the desktop, and an opener runs a `.desktop` entry or a
script. Three checks, all needed: the request comes from a pane that runs a
ranma and that a key or a click was passed to in the last 35 seconds (as
`paste_image`'s request, with room for a chain's fetch in the middle); the
name has a picture, PDF, audio or video extension; and the bytes start the
way that kind does, because an opener goes by content as well as by name.
HTML and SVG are left out on purpose: a browser runs their scripts.

**The kinds are a setting (2026-12-17).** `open_here_kinds` lists the
extensions opened; out of the box it is the picture, PDF, audio and video
list above, so nothing changed for anyone who does not set it. It may also
name `html`, `htm`, `svg`, `txt`, `md`, `json` and `csv`: an HTML report on
the VPS (a coverage or usage page) was refused with no way to open it but
copying it over by hand. Those are checked as plain text (UTF-8, no control
characters but tab, newline, CR, form feed and escape, no `#!`, no
`[Desktop Entry]`), because without a desktop environment `xdg-open` asks
`file`, which names a file by its content. The list is an allowlist of kinds
ranma knows how to check, not a free one: naming `sh`, `desktop` or any
other extension is a config error, since a kind with no content check is
one the guard cannot hold. Allowing HTML or SVG is the owner's trade: a
browser runs their scripts from `file://`, so a compromised far machine
could run script in the local browser after a click there. The other two
checks (a recent key or click into a pane running ranma, the bytes) still
apply.

**Any other file asks, rather than failing (2026-12-17, the same day).** A
refusal left no way to open a file the owner had just clicked on purpose,
short of editing the list for one file. So a file that is not of a kind
opened unasked, or whose bytes are not its name's, or that has no
extension, is fetched all the same and comes up as a question on the
machine at the keyboard, saying why, and saying louder when the bytes or
the name look runnable (`#!`, `[Desktop Entry]`, ELF, `MZ`, `.sh`,
`.exe` and the like). The list's meaning moved from "may open" to "opens
without asking". What keeps a far machine from opening things on the
desktop is now the question, on top of the recent key or click:

- **Only `y`, never Enter.** The question arrives on its own when the
  fetch ends, not at a key, and Enter is the key a shell user is most
  likely to have in flight.
- **Its first 0.6 s drop keys** (`picker::CONFIRM_OPEN_ARMS_AFTER`), so a
  `y` typed in a word just before it showed is not an answer.
- **Only the ranma at the keyboard judges.** A middle ranma of a chain
  passes any file on without checking its kind, since it opens nothing and
  a question there would be asked of nobody; the list that counts is the
  one at the keyboard. Before this each hop refused with its own list.

The config list still takes only kinds ranma can check the bytes of: a
kind on it is opened with no question, which is only safe for a kind whose
content was verified.

A plain `ssh` pane with nothing on the far side is not covered: the click
is this ranma's, its openpath looks for the path on this machine, and
nothing tells it the pane's far directory reliably. A ranma on the far side
is the supported way, and every interactive shell here starts one.

### Downloading a far file here

**Decided 2026-12-08.** Opening is for looking; a log, an archive or a
report on the VPS is wanted *on* the desktop. `ranma.download_here(path)`
travels the same way as `open_here` (`download-here;<hex path>` over the
nested OSC, the same fetch, the same chain), and the ranma at the keyboard
does something else with what arrives: it copies it into its Downloads
folder and opens the folder, not the file. Nested protocol 4
(`DOWNLOAD_HERE_SINCE`) is the version that takes it; reports still go out
in the outer's version, so an older outer keeps its bar.

- **No kind rule, because nothing runs the file.** `open_here`'s list of
  viewer kinds and its look at the first bytes exist because an opener
  executes a `.desktop` entry or a script. A folder opened in a file manager
  runs nothing, so a download takes any file. The other guard stays, and is
  now the one that matters: the request is heard only from a pane that runs
  a ranma and was clicked or typed into in the last 35 seconds, or a
  compromised server could fill Downloads.
- **Downloads, not the private temp folder.** `open_here`'s copies live
  under `$TMPDIR`, which is RAM on the workstation and gone at a reboot:
  right for a viewer, wrong for a file asked to be kept. Only the last ranma
  writes there; one in the middle of a chain keeps its copy in its temp
  folder just long enough to pass it on.
- **On Android, announce the file, do not open the folder** (2026-12-18,
  c532). Termux's `xdg-open` is `termux-open`, which hands Android a file
  and ignores a folder, so a phone's download landed silently. The folder
  has no opener on Android at all; what makes a file found there is the
  media store, so the last ranma runs `termux-media-scan` on it (Files'
  recent list, the gallery for a picture) and its toast names the path.
  Decided by `target_os`, not the environment, since the Termux build is
  the Android target and a server's environment can be scrubbed. A
  missing `termux-media-scan` is not an error: the file is saved, which is
  the point.
- **Never overwrite.** A taken name is numbered as browsers number one
  (`a (2).pdf`), and the file is created with `create_new`, so a name taken
  between the look and the write is skipped rather than replaced. The same
  bytes under the same name are the copy already there, so downloading
  twice does not leave two.
- **The same 50 MB and 30 seconds as opening**, since the fetch is the same
  one, held in memory. A larger file wants streaming to disk; until something
  asks for that, the limit says so in its toast. How far a fetch has got is
  shown (below, "A transfer shows how far it has got").

### A transfer shows how far it has got

**Decided 2026-12-17.** An upload (a paste into a pane that runs ssh) and a
fetch from across ssh (`open_here`, `download_here`) each put up a toast
that lasted three seconds, whatever the transfer took. A 40 MB upload over
a slow link left nothing on the screen for most of its 30 seconds, with the
keys typed into that pane held and no sign why.

- **One toast per transfer, for as long as it runs.** It comes up when the
  transfer starts (`uploading to vps`, with `Esc cancels` under it;
  `downloading report.pdf from vps`), stays until the transfer ends, and is
  then rewritten in place into what happened: `uploaded to vps` for two
  seconds, `downloaded to ~/Downloads/report.pdf`, or the failure, urgent.
  The same toast, so the stack does not jump. An open's toast just goes,
  since the viewer coming up says the file came. Dismissed meanwhile, a
  toast is not brought back for a success, but is for a failure.
- **A bar under the text.** `██████░░░░  60% 3.0/5.0 MB`: done in the
  toast's edge colour, what is left in `bar_dim`, the count in the text's
  colour. It takes the toast's whole width, so the toast does not change size
  as the count moves. With no size known yet, only the count shows.
- **Counted where the bytes move.** The upload's stdin goes through a pipe
  ranma fills in 64 KB pieces, counting what ssh takes. ssh takes no more
  than its window ahead of the far side, so the count keeps up with the
  network rather than racing to 100% at once. A download's far command is
  `sh -c 'wc -c < "$1" && exec cat -- "$1"'`: the size on a line of its own,
  then the file, read off the front (`paste::sized_header`, which reads
  BSD's padded `wc` too). `sh` runs it whatever the login shell is, and the
  path goes as its argument, never inside the script. A retry starts its
  count again.
- **Moved five times a second**, from the event loop's own timers
  (`transfer_due`), never from the transfer's thread: the thread only bumps
  two atomics (`paste::Meter`), and the drawing stays on the loop. The tick
  stops when no transfer runs.

### Toasts from a nested ranma go in the outer's stack

**Decided 2026-12-17.** Each ranma stacked its toasts in its own corner. A
ranma inside a pane that fills the screen has the same corner as the one
around it, so its toasts were drawn on top of the outer's, two boxes in one
place. An inner ranma's toast was also never seen while its pane was
unfocused or on another workspace (the gap "Nested bars" left open).

- **The inner sends, the outer draws.** Under an outer of nested protocol 5
  (`TOASTS_SINCE`), a ranma draws no toasts of its own. Whenever its list
  changes it sends the whole list up (`toasts;<json>` over the nested OSC:
  id, text, source, icon, detail, urgency, timeout, progress). The whole
  list, so one that is lost is made good by the next. The outer keeps a
  toast of its own per inner one, in its one stack, named after the inner's
  host when the inner gave no source. Under an older outer the inner draws
  its own, as before.
- **The inner owns the content; the outer owns the time.** A changed toast
  is remade in place. One the inner no longer sends goes, though only once
  the pointer leaves the toasts (`Toasts::expire_soon`), since the owner may
  be reading it. The timeout is timed again on the outer's clock, which is
  the one the pointer holds. A toast dismissed in the outer is not brought
  back when only its bar moves, but is when what it says changes (a transfer
  ending, a job failing).
- **A click goes back down.** Clicking the outer's copy dismisses it and
  writes `ranma-toast <token> <id>` into the pane, as a module's click goes
  (`click_paste`), so the inner runs what a click on it runs: a Lua toast's
  `on_click`, a failed update's log. Only a pane that runs a ranma is heard,
  and a ranma that ends, or whose pane closes, takes its copies with it: an
  inner that quit mid-upload would otherwise leave its toast for a day.
- **Chains work by themselves.** A ranma in the middle shows its inner's
  toasts in its own list, and that list goes up like the rest.

### A plugin screen that outlives a reload, and folds

**Decided 2026-12-08**, for hako's reworked screen
(`hako.ranma/doc/handoffs/HAKO_REWORK*`; ranma keeps a copy of its mock in
`doc/handoffs/HAKO_REWORK_MOCK.txt` for the cell-for-cell tests). A plugin
manager writes into the folders ranma watches, so every pull set off a
reload, and every reload closed its screen: the user watched the list close
and reopen at the top, once per plugin. Two things in ranma end that.

- **Reloads held by name, not suppressed.** `ranma.hold_reload(name)` makes
  the watcher's reloads wait and `release_reload(name)` lets one go. It is a
  hold, not an off switch, so an edit made meanwhile is never lost, only
  late; named, so two plugins do not release each other; capped at 10
  minutes, so a plugin that errors before its release does not leave the
  config stuck. A reload asked for still goes at once: the user asking wins
  over a plugin waiting, and that reload drops the Lua the holds came from,
  so it clears them.
- **A screen is kept over a reload, not carried through it.** Its functions
  belong to the Lua that goes, so nothing can run them. ranma keeps the
  drawing and the user's place (selection, scroll, typed filter, folds), and
  the plugin's new Lua takes it back by `id` with a fresh description. Keys
  wait in between rather than being queued: a queued `x` landing on a
  different list after the reload is how the wrong plugin gets removed. Two
  seconds, then it closes, because a plugin that failed to load must not
  leave a screen nobody answers. The handoff asked for 1 to 2 seconds; ranma
  takes the upper end, since a cold load with many plugins can take one.
- **`ranma.screen_kept(id)`, beyond the handoff.** The handoff had the plugin
  reopen its screen from `after_load` unconditionally; that would open hako
  after every reload, including ones made while it was closed. A plugin asks
  whether its screen was kept and reopens only then.
- **Folds are the user's, and are ranma's to keep.** A plugin redraws its
  body every second during a run; if the fold lived in the plugin's
  description, every redraw would have to carry it back. ranma keeps the
  user's choice by the heading's `id` over `fold`'s default. A filter opens
  every fold, because a match hidden under a folded group is a filter that
  lies.
- **`esc` clears a typed filter before it closes**, but not a query the
  plugin opened with: that one is the screen's reason to exist (a prompt's
  pattern), and two presses to close it would be a surprise.
- **The rule and the footer are text, not keys.** `rule_keys` only names
  keys, as the bottom edge names `esc close`; what they do stays in `keys`,
  where the keys card and the strictness already look.

## Non-goals

- Keeping processes across a reboot. Nothing survives one. A server's
  snapshot brings back its sessions, layouts, directories and commands as new
  processes (see "Layouts"); the old ones are gone.
- Remote hosts, SSH or web servers, multi-client tree sync (clients keeping
  copies of the layout in step). Several terminals showing one server's screen is
  not that; see "Several terminals on one server".
- An agent inbox or any AI integration in the core. A Lua hook can do that for
  someone who wants it.
- Native Windows. WSL2 is the Windows story (see "Linux and macOS, not native
  Windows").
- Matching tmux feature for feature. The tmux shim is a stated subset for
  programs that drive tmux, grown only from its log (see above). What ranma
  took from tmux's styling and layouts it took in its own terms ("Looks",
  "Layouts"), not as tmux's options.
