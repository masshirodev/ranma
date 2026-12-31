#!/bin/bash
# End-to-end check of a release build inside a private, headless tmux server.
#
# Unit tests cover the layout tree, key encoding and config; they cannot see a
# frame. This drives the real binary the way a person would and asserts on what
# the screen shows, plus the two numbers the design promises: zero CPU when idle,
# and a flood that does not stall. See doc/TESTING.md.
set -euo pipefail

cd "$(dirname "$0")/.."
cargo build --release -q
BIN="$PWD/target/release/ranma"
SOCK="ranma-smoke-$$"
T() { tmux -L "$SOCK" "$@"; }
screen() { T capture-pane -p -t s; }
# The journal's tail too: whether a reload a step waited on ran, and when,
# is there and not on the screen (a reload's "config reloaded" reads the same
# whichever reload put it up).
fail() {
  echo "FAIL: $*"; echo "--- screen:"; screen
  [ -n "${STATE:-}" ] && [ -f "$STATE/ranma/ranma.log" ] && { echo "--- journal:"; tail -n 20 "$STATE/ranma/ranma.log"; }
  T kill-server 2>/dev/null; exit 1
}
wait_for() { # pattern, tries
  for _ in $(seq 1 "${2:-40}"); do screen | grep -q -- "$1" && return 0; sleep 0.25; done
  return 1
}
# Until the pattern is on screen at least COUNT times; a fixed sleep fails on a
# box busy enough that a shell takes longer than it to answer.
wait_count() { # pattern, count
  for _ in $(seq 1 40); do
    [ "$(screen | grep -o -- "$1" | wc -l)" -ge "$2" ] && return 0
    sleep 0.25
  done
  return 1
}
# Until a check holds, read every quarter second for up to TRIES tries. A
# step that reads the screen once after a fixed sleep fails when the box is
# busy enough that the frame comes later than the sleep (cards c454, c478);
# this waits for the frame and fails only when it never comes. A check that
# something does NOT happen keeps its sleep: there is nothing to wait for.
poll() { # tries, command...
  local n=$1
  shift
  for _ in $(seq 1 "$n"); do "$@" && return 0; sleep 0.25; done
  return 1
}
# Whether the output of FUNC (screen, bar, a session's capture) matches;
# the rest are grep's arguments. `hides` is the opposite, to wait for a
# thing to go.
# Captured, then matched: not piped into `grep -q` (see `ours` for why).
shows() {
  local f=$1 out
  shift
  out=$("$f" 2>/dev/null) || true
  grep -q "$@" <<<"$out"
}
hides() { ! shows "$@"; }
# Whether tmux's buffer (where OSC 52 from ranma lands) holds exactly TEXT.
buffer_is() { [ "$(T show-buffer 2>/dev/null)" = "$1" ]; }

# An empty config dir: the smoke test checks the defaults, not the user's config.
CFG=$(mktemp -d)
# Private runtime and cache dirs: the servers started here have their own
# sockets and logs, and can never be found by (or attach to) the user's.
# Under /tmp, not $TMPDIR: macOS's is a /var/folders path too long for
# ranma/<name>.sock to fit in a socket address, so ranma would put its socket
# in /tmp/ranma-UID instead, and the steps that ask $RT/ranma/1.sock would
# miss it (the upgrade step did, on macOS CI, from 2026-11-05).
RT=$(mktemp -d /tmp/ranma-smoke.XXXXXX)
CACHE=$(mktemp -d)
# Saved layouts are state: the test's go here, never into the user's.
STATE=$(mktemp -d)
# A private data dir holding a stub hako. The default plugin manager is cloned
# into the data dir on a first start: with the user's, the test loaded their
# real hako; with none (a CI runner), it cloned from the network and its toasts
# covered the top row. The stub is what the core needs, `setup`, and no more.
DATA=$(mktemp -d)
mkdir -p "$DATA/ranma/hako/hako.ranma/lua/hako"
echo 'return { setup = function() end }' > "$DATA/ranma/hako/hako.ranma/lua/hako/init.lua"
# The shells name themselves in the title, as Arch's /etc/bash.bashrc has them
# do and Ubuntu's does not: steps read pane titles, which should not depend on
# the distro the test runs on. Exported, so the private tmux passes it on.
# The host is cut to 12 characters: a CI runner's name (macOS's run to sixty)
# would fill the border and push a badge off it.
export PROMPT_COMMAND='h=${HOSTNAME%%.*}; printf "\033]0;%s@%s:%s\007" "$USER" "${h:0:12}" "${PWD/#$HOME/\~}"'
# No SSH variables: the title names the host only where a step asks for it.
# No RANMA_MOBILE: run from a phone's session it would make every client a
# phone, and the desk in the mobile-view step could never take the screen back.
# The panes' shell: the bash on PATH. macOS's /bin/bash is 3.2, which keeps
# a raw terminal past its prompt and writes ${PWD/#$HOME/\~} with the backslash.
PANE_SHELL="$(command -v bash)"
# No display: with one, every copy the checks make would also land on the
# desktop's clipboard (system_clipboard).
ENV="env -u WAYLAND_DISPLAY -u DISPLAY -u SSH_CONNECTION -u SSH_TTY -u SSH_CLIENT -u RANMA_MOBILE XDG_RUNTIME_DIR=$RT XDG_CACHE_HOME=$CACHE XDG_STATE_HOME=$STATE XDG_DATA_HOME=$DATA RANMA_CONFIG_DIR=$CFG RANMA_NO_UPDATE_CHECK=1 SHELL=$PANE_SHELL"
# A process's command line and environment, one word a line: /proc on
# Linux, ps on macOS (whose -E appends the environment to the command).
proc_cmd() {
  if [ -r "/proc/$1/cmdline" ]; then tr '\0' ' ' < "/proc/$1/cmdline"; else ps -ww -p "$1" -o command= 2>/dev/null; fi
}
proc_env() {
  if [ -r "/proc/$1/environ" ]; then tr '\0' '\n' < "/proc/$1/environ"; else ps -wwE -p "$1" -o command= 2>/dev/null | tr ' ' '\n'; fi
}
# ranma's processes, by exact name. Termux's pgrep matches nothing with -x
# (not even its own shell), so the name is checked here instead: from /proc
# where there is one (older procps in Termux prints comm as a cut-off path),
# else from ps (macOS, which prints the full path).
ranma_pids() {
  local p c
  for p in $(pgrep ranma); do
    if [ -r "/proc/$p/comm" ]; then c=$(<"/proc/$p/comm"); else c=$(basename -- "$(ps -o comm= -p "$p" 2>/dev/null)"); fi
    [ "$c" = ranma ] && echo "$p"
  done
}
proc_ppid() {
  if [ -r "/proc/$1/stat" ]; then
    local s
    read -r s 2>/dev/null <"/proc/$1/stat" || return 0
    s=${s##*) } # past the name, which may hold spaces or parentheses
    set -- $s
    echo "$2"
  else
    ps -o ppid= -p "$1" 2>/dev/null | tr -d ' '
  fi
}
# Whether process PID is one of this test's ranmas. Read into a variable and
# matched there, never piped into `grep -q`: grep quits at the first match, and
# under pipefail the writer still writing (tr, whose environment comes in 8 KB
# pieces, more than one for most) is killed by SIGPIPE and the match reads as a
# miss. With every core busy, 22 calls in 300 found no server (card c478).
ours() { # PID
  local e
  e=$(proc_env "$1" 2>/dev/null) || return 1
  grep -qx "XDG_RUNTIME_DIR=$RT" <<<"$e"
}
# Whether process PID is the server NAME, by its arguments: `server --name
# NAME`, followed by nothing or by the `--resume` an upgrade adds. Not any
# ranma whose command holds " server ": a client is a different process, and
# so is the next server along (`attach 2`, a nested ranma's).
is_server() { # PID NAME
  local c
  c=$(proc_cmd "$1" 2>/dev/null) || return 1
  case " $c " in *" server --name $2 "*) ;; *) return 1 ;; esac
  ours "$1"
}
# The process of server NAME (default 1) of this test. Its child between fork
# and exec (a shell or a bar command starting) has its parent's name, command
# and environment, and a higher pid: it is told apart by its parent being the
# server. Nothing printed unless exactly one process is the server, polled for
# up to five seconds so a process in passing does not decide it.
server_pid() { # [NAME]
  local name=${1:-1} p found
  for _ in $(seq 1 20); do
    found=()
    for p in $(ranma_pids); do
      is_server "$p" "$name" || continue
      is_server "$(proc_ppid "$p")" "$name" && continue
      found+=("$p")
    done
    [ "${#found[@]}" -eq 1 ] && { echo "${found[0]}"; return 0; }
    sleep 0.25
  done
  return 0
}
# Whether no process is server NAME of this test: what a server that was
# told to quit has become once it has really gone, its socket with it.
no_server() { # NAME
  local p
  for p in $(ranma_pids); do
    is_server "$p" "$1" && return 1
  done
  return 0
}
cleanup() {
  T kill-server 2>/dev/null || true
  # tmux leaves its socket behind when the server is killed.
  [ -n "${TSOCK:-}" ] && rm -f "$TSOCK"
  # Servers outlive their terminals by design; the test's must not outlive it.
  # A server missed here runs on after the test, its runtime dir gone.
  for p in $(ranma_pids); do
    if ours "$p"; then kill "$p" 2>/dev/null || true; fi
  done
  # /tmp is often a tmpfs, so what a run leaves there is memory until reboot.
  rm -rf "$CFG" "$RT" "$CACHE" "$STATE" "$DATA" "${TCONF:-}" "${MCFG:-}" "${PCFG:-}" "${FAKE:-}" "${LAZY:-}"
  true
}
trap cleanup EXIT
# Host colours are set in the server's config, so they exist before ranma
# starts and asks for them (setting them after new-session is a race).
TCONF=$(mktemp)
echo "set -g window-style 'fg=#cdd6f4,bg=#1e1e2e'" > "$TCONF"
# In /, not the checkout: the panes' titles name their directory, and a
# checkout deep enough (a worktree under ~/projects/worktrees) left the badge
# step no room on the border, so it failed by where it was run from.
T -f "$TCONF" new-session -d -s s -x 120 -y 30 -c / \
  "$ENV PS1='$ ' $BIN; echo RANMA_EXIT=\$?; sleep 30"
TSOCK=$(T display -p '#{socket_path}')

bar() { screen | tail -1; }
# Let OSC 52 from ranma land in tmux's buffer, so a copy can be read back.
T set -g set-clipboard on
wait_for '╭' || fail "no pane border drawn"
bar | grep -Eq '^ 1[: ]' || fail "no workspaces module in the bar"
# An unnamed workspace is named after the program in its focused pane.
for _ in $(seq 1 20); do bar | grep -q '^ 1:bash ' && break; sleep 0.25; done
bar | grep -q '^ 1:bash ' || fail "workspace 1 is not named after its program ($(bar))"
T display -p -t s '#{pane_title}' | grep -q '^⧉ ranma' || fail "no mark in the title"
T display -p -t s '#{pane_title}' | grep -q '^⧉ ranma@' && fail "the host is in the title of a local terminal"
bar | grep -Eq '[0-9]{2}:[0-9]{2} *$' || fail "no clock module in the bar"

# Split: leader, then t.
T send-keys -t s C-b t
side_by_side() { [ "$(screen | head -1 | grep -o '╭' | wc -l)" -eq 2 ]; }
poll 20 side_by_side || fail "expected two panes side by side"

# A float opens straight into the floating layer: the tiles beside it keep
# their sizes, from `ranma open --float` and from `ranma.open` alike. In the
# background, so focus stays where the rest of this script expects it.
cat > "$CFG/float.sh" <<SH
tiles() { $BIN panes --json | tr '}' '\n' | grep '"floating":false' | grep -o '"cols":[0-9]*' | tr '\n' ' '; }
floats() { $BIN panes --json | grep -o '"floating":true' | wc -l | tr -d ' '; }
B=\$(tiles)
$BIN open -d --float 60 60 -- sleep 3; sleep 0.5; F=\$(tiles); NF=\$(floats)
$BIN lua 'ranma.open { command = "sleep 3", float = 50, background = true }'; sleep 0.5; L=\$(tiles); NL=\$(floats)
if [ "\$B" = "\$F" ] && [ "\$B" = "\$L" ] && [ "\$NF\$NL" = 12 ]; then echo FLOATS_OK; else echo "FLOATS_BAD [\$B] [\$F] [\$L] \$NF \$NL"; fi
SH
T send-keys -t s "clear; bash $CFG/float.sh" Enter
wait_for 'FLOATS_' 24 || fail "the float check did not finish"
screen | grep -q 'FLOATS_OK' || fail "opening a float resized the tiles: $(screen | grep -o 'FLOATS_BAD.*')"
# Until both floats are gone, asked of the server: they carry no title to
# read off the screen, and one still open lies over the border the drag step
# presses (which passed only because the steps between took over 3 seconds).
panes_json() { $ENV RANMA_SOCKET="$RT/ranma/1.sock" "$BIN" panes --json; }
poll 40 hides panes_json '"floating":true' || fail "the floats did not close when their command ended"
poll 20 side_by_side || fail "the two tiles did not come back after the floats"
T send-keys -t s clear Enter; sleep 0.3

# WM mode shows in the bar; Esc and Enter both leave it.
T send-keys -t s C-b
wait_for ' WM ' || fail "WM mode indicator missing"
T send-keys -t s Escape
poll 20 hides bar ' WM ' || fail "Esc did not leave WM mode"
# WM mode first, or the poll below could pass before the leader was read.
T send-keys -t s C-b
wait_for ' WM ' || fail "WM mode indicator missing the second time"
T send-keys -t s Enter
poll 20 hides bar ' WM ' || fail "Enter did not leave WM mode"

# The which-key hint: a pause in WM mode shows it on the bar; Esc takes it
# away with WM mode.
T send-keys -t s C-b
wait_for '╭ ctrl+b' || fail "a pause in WM mode did not show the which-key hint"
wait_for '? all keys' 8 || fail "the hint has no footer"
T send-keys -t s Escape
poll 20 hides screen '╭ ctrl+b' || fail "the hint stayed after leaving WM mode"

# The palette's `:!` runs a shell command in a float that stays when it ends,
# and q closes it.
T send-keys -t s C-b
wait_for ' WM ' || fail "WM mode indicator missing before the palette"
T send-keys -t s ':'
wait_for 'an action, then its argument' || fail "leader : did not open the palette"
T send-keys -t s -l '!echo shell-$((40 + 2))'
wait_for 'run  echo shell-' || fail "the palette did not offer the shell line"
[ -z "${SMOKE_SHOW:-}" ] || screen
T send-keys -t s Enter
wait_for '\[exited 0\]' || fail "a shell command from the palette did not stay"
shows screen 'shell-42' || fail "a shell command's output is not in its float"
[ -z "${SMOKE_SHOW:-}" ] || screen
T send-keys -t s q
poll 20 hides screen '\[exited 0\]' || fail "q did not close the shell command's float"

# Alt+Left is a global bind: focus moves without the leader. Typing lands left.
T send-keys -t s M-Left; sleep 0.3
T send-keys -t s 'echo went-left' Enter
wait_for '^│went-left' || fail "Alt+Left did not focus the left pane"

# A click focuses the pane under it (SGR mouse bytes, as a terminal sends them).
T send-keys -t s -l $'\e[<0;100;5M'; T send-keys -t s -l $'\e[<0;100;5m'; sleep 0.3
T send-keys -t s 'echo clicked-right' Enter
wait_for '││clicked-right' || fail "click did not focus the right pane"

# Dragging the border between the two panes resizes them (left one grows).
W0=$(screen | head -1 | sed 's/╮.*//' | wc -m)
for e in '0;60;10M' '32;66;10M' '32;70;10M' '0;70;10m'; do
  T send-keys -t s -l $'\e[<'"$e"; sleep 0.1
done
sleep 0.3
W1=$(screen | head -1 | sed 's/╮.*//' | wc -m)
[ "$W1" -gt "$W0" ] || fail "dragging the border did not resize ($W0 -> $W1)"

# Dragging in a pane's text selects it and copies it on release (OSC 52).
T send-keys -t s 'clear; echo selectme-ok' Enter; sleep 0.4
row=$(screen | grep -n '│selectme-ok' | head -1 | cut -d: -f1)
# Its column, in characters (the borders are multi-byte), whichever pane it is in.
prefix=$(screen | sed -n "${row}p" | sed 's/│selectme-ok.*//')
col=$(( $(printf '%s' "$prefix" | wc -m) + 2 ))
for e in "0;$col;${row}M" "32;$((col + 5));${row}M" "32;$((col + 10));${row}M" "0;$((col + 10));${row}m"; do
  T send-keys -t s -l $'\e[<'"$e"; sleep 0.1
done
poll 20 buffer_is selectme-ok || fail "mouse selection was not copied ($(T show-buffer 2>/dev/null))"

# Typing reaches the focused pane; tabs do not leave stale cells behind.
T send-keys -t s 'printf "1234567890\n"; printf "ab\tZ\n"' Enter
wait_for 'ab      Z' || fail "tab rendering or input passthrough"

# Synchronized input (in the x folder): both panes marked, one line typed reaches both; then
# unmarked, the next line reaches the focused pane only.
T send-keys -t s C-b x a Left x a Escape
poll 20 shows bar '⇉ sync 2' || fail "marking two panes did not show in the bar ($(bar))"
T send-keys -t s 'echo sync''ed-both' Enter
wait_count '│synced-both' 2 || fail "synchronized input did not reach both panes"
T send-keys -t s C-b x A Escape
poll 20 hides bar 'sync' || fail "sync_clear left panes marked"
T send-keys -t s 'echo only''-one' Enter
wait_count '│only-one' 1 || fail "unmarked, typing reached no pane"
# Then long enough for a second copy to have arrived, were there one.
sleep 0.5
[ "$(screen | grep -o '│only-one' | wc -l)" -eq 1 ] || fail "unmarked, typing still reached both panes"
T send-keys -t s C-b Right Escape; sleep 0.3

# Workspaces: 2 appears in the bar while current, and goes when left empty.
T send-keys -t s C-b 2 Escape
poll 20 shows bar -E ' 1(:[a-z]+)?  2(:[a-z]+)? ' || fail "workspace 2 not shown in the bar"
T send-keys -t s C-b 1 Escape
poll 20 hides bar ' 2 ' || fail "empty workspace 2 still in the bar"
# Enter, and the keypad's Enter, on an empty workspace open a shell there.
for enter in Enter KPEnter; do
  T send-keys -t s C-b 3 Escape; sleep 0.3
  screen | grep -q '╭' && fail "workspace 3 is not empty to begin with"
  # The splash says so: the logo's first row and the Enter key.
  wait_for '_______' 8 || fail "no splash logo on an empty workspace"
  screen | grep -q 'Enter   open a shell' || fail "the splash does not name Enter"
  screen | grep -q 'ctrl+b ?   every key' || fail "the splash does not name the help key"
  T send-keys -t s "$enter"
  wait_for '╭' 20 || fail "$enter on an empty workspace opened no pane"
  for _ in $(seq 1 20); do bar | grep -q ' 3:bash ' && break; sleep 0.25; done
  bar | grep -q ' 3:bash ' || fail "$enter opened the pane somewhere else ($(bar))"
  T send-keys -t s 'exit' Enter; sleep 0.6
  T send-keys -t s C-b 1 Escape; sleep 0.3
done

# A click in the bar reaches no program. Its press was always ranma's, but the
# release and the motion over the bar went to the focused pane, clamped to its
# nearest row, so a mouse-driven program was clicked on its bottom line.
cat > "$CFG/mouse.py" <<'PY'
import os, sys, termios, tty
# Put back what it found: an older bash (macOS's 3.2) keeps the raw mode at
# its next prompt, and every newline after it lands a column on.
saved = termios.tcgetattr(0)
tty.setraw(0)
try:
    os.write(1, b"\x1b[?1003h\x1b[?1006hmouse-ready\r\n")
    with open(sys.argv[1], "wb", buffering=0) as log:
        while (b := os.read(0, 256)) and b != b"q":
            log.write(b)
    os.write(1, b"\x1b[?1003l\x1b[?1006l")
finally:
    termios.tcsetattr(0, termios.TCSADRAIN, saved)
PY
T send-keys -t s "clear; python3 $CFG/mouse.py $CFG/mouse.log" Enter
wait_for 'mouse-ready' || fail "mouse probe did not start"
bx=$(( $(bar | sed -E 's/ 1(:[a-z0-9]*)? .*//' | wc -m) + 1 ))
by=$(screen | wc -l)
for e in "35;$bx;${by}M" "0;$bx;${by}M" "0;$bx;${by}m"; do
  T send-keys -t s -l $'\e[<'"$e"; sleep 0.1
done
sleep 0.3; T send-keys -t s q; sleep 0.3
[ -s "$CFG/mouse.log" ] && fail "a click in the bar reached the pane: $(cat -v "$CFG/mouse.log")"

# Hot reload: a broken config is reported at once and the old one kept.
echo 'ranma.bind("x", "fly")' > "$CFG/init.lua"
wait_for 'config error, kept the old one' 8 || fail "reload error not shown"
rm "$CFG/init.lua"

# Looks from a theme: an ascii border, the title on the bottom edge from its
# format (the program is read after the next keypress, not by a frame), and
# arrows on the focused pane. Without the theme, the defaults come back.
mkdir -p "$CFG/themes"
cat > "$CFG/themes/smoke.toml" <<'TOML'
[border]
style = "ascii"
title = "bottom"
title_align = "right"
title_format = " #{index}[ {program}] "
indicator = "arrows"
TOML
echo 'ranma.set { theme = "smoke" }' > "$CFG/init.lua"
# A reload waits out a debounce and loads Lua: on a box busy with other
# suites that took over the 2 seconds these steps first allowed, so they get
# the default like the rest (failed once on a push, 2026-12-09).
wait_for '^+-' || fail "the theme's ascii border was not drawn"
T send-keys -t s 'true' Enter
wait_for '#1 bash +' 8 || fail "the border title did not follow its format and position"
wait_for '▶' 2 || fail "no arrows on the focused pane"
rm "$CFG/init.lua"
wait_for '╭' || fail "the default border did not come back"

# Idle: zero CPU over five seconds.
PID=$(server_pid)
[ -n "$PID" ] || fail "no ranma server process found"
# CPU time in hundredths of a second: utime + stime on Linux, ps's
# [[h:]m]:s.cc on macOS, the same resolution.
ticks() {
  if [ -r "/proc/$PID/stat" ]; then awk '{print $14+$15}' "/proc/$PID/stat"
  else ps -p "$PID" -o time= | awk -F'[:.]' '{ n = NF; c = $n; s = $(n-1); m = (n > 2) ? $(n-2) : 0; h = (n > 3) ? $(n-3) : 0; print ((h*60+m)*60+s)*100+c }'; fi
}
rss() { if [ -r "/proc/$PID/status" ]; then awk '/VmRSS/{print $2" "$3}' "/proc/$PID/status"; else echo "$(ps -p "$PID" -o rss=) kB"; fi; }
a=$(ticks); sleep 5; b=$(ticks)
[ $((b - a)) -le 1 ] || fail "idle CPU: $((b - a)) ticks in 5s"
echo "idle: $((b - a)) ticks in 5s, RSS $(rss)"

# Flood: two million lines must finish and leave a correct screen.
T send-keys -t s 'time seq 1 2000000' Enter
wait_for '^│*real' 160 || wait_for 'real' 160 || fail "flood did not finish"
screen | grep -q 'real[0-9]' && fail "stale cells after flood"
echo "flood: $(screen | grep -o 'real.*s' | head -1)"

# A program asking for the background gets the host's (OSC 11).
T send-keys -t s "printf '\\033]11;?\\033\\\\'; IFS= read -rs -t 1 -d '\\' r; printf '%q\\n' \"\$r\"" Enter
wait_for 'rgb:1e1e/1e1e/2e2e' 8 || fail "OSC 11 was not answered with the host background"

# A new pane starts in the focused pane's directory. /dev is a directory on
# every system the smoke runs on; Android (Termux) has no /usr/share.
T send-keys -t s 'cd /dev' Enter; sleep 0.2
T send-keys -t s C-b t; sleep 0.8
T send-keys -t s 'pwd' Enter
wait_for '│/dev *│' || fail "new pane did not start in the focused pane's directory"
T send-keys -t s 'exit' Enter; sleep 0.5

# A saved layout: loaded on an empty workspace, its panes start in their
# directories with their commands typed in; saved back, it keeps the shape.
mkdir -p "$STATE/ranma/layouts"
cat > "$STATE/ranma/layouts/smoke.toml" <<'TOML'
split = "horizontal"
[[children]]
cwd = "/dev"
command = "echo layout-$((40 + 2))-ok"
[[children]]
cwd = "/nonexistent-dir"
TOML
T send-keys -t s "$BIN action 'workspace 4' && $BIN action 'load_layout smoke'" Enter
wait_for 'layout-42-ok' || fail "load_layout did not type the saved command"
wait_for 'layout smoke: 2 panes opened' || fail "load_layout did not say what it opened"
T send-keys -t s "$BIN action 'save_layout smoke-back'; sleep 0.5; grep -c '^cwd = \"/dev\"' $STATE/ranma/layouts/smoke-back.toml" Enter
wait_for '│1 *│' || fail "save_layout did not write the pane's directory"
T send-keys -t s 'exit' Enter; sleep 0.4
T send-keys -t s 'exit' Enter; sleep 0.6
T send-keys -t s C-b 1 Escape; sleep 0.3

# `ranma notify` in a pane reaches this ranma and shows a toast.
T send-keys -t s "$BIN notify smoke-toast-ok" Enter
wait_for '│ smoke-toast-ok' || fail "ranma notify did not show a toast"

# Plugins and events: a plugin dropped into plugin/ loads on its own, and
# hears a command start, a directory, a title, a bell, a pane gone quiet, and
# its own event, emitted from a timer.
EVLOG="$STATE/events.log"
mkdir -p "$CFG/plugin"
cat > "$CFG/plugin/events.lua" <<LUA
ranma.set { pane_idle = 0.5 }
local function log(s) local f = io.open("$EVLOG", "a") f:write(s, "\\n") f:close() end
ranma.on("command_started", function(e) log("started " .. e.pane) end)
ranma.on("cwd_change", function(e) log("cwd " .. e.cwd .. " host=" .. tostring(e.host)) end)
ranma.on("title_change", function(e) if e.title == "smoke-title" then log("title") end end)
ranma.on("bell", function(e) log("bell visible=" .. tostring(e.visible)) end)
ranma.on("pane_idle", function(e) log("idle") end)
ranma.on("user:smoke", function(d) log("user " .. d.n) end)
ranma.on("config_reload", function() ranma.defer(10, function() ranma.emit("smoke", { n = 7 }) end) end)
LUA
sleep 1
T send-keys -t s "printf '\\033]133;C\\007\\033]7;file://smokehost/tmp/a%%20b\\007\\033]2;smoke-title\\007\\a'; for i in 1 2 3; do echo burst; done" Enter
for want in "started " "cwd /tmp/a b host=smokehost" "title" "bell visible=true" "idle" "user 7"; do
  poll 20 grep -qF "$want" "$EVLOG" 2>/dev/null || fail "plugin event missing: '$want' (log: $(tr '\n' '|' < "$EVLOG" 2>/dev/null))"
done
# `ranma health` names the plugin and its hooks; `ranma lua` evaluates in the
# running configuration and shows what came back.
T send-keys -t s "$BIN health | grep -c 'plugin   ok.*events.lua'; $BIN lua '{ n = 1 + 1, s = ranma.state().mode }'" Enter
wait_for '{ n = 2, s = "normal" }' 8 || fail "ranma lua did not show the table it returned"
screen | grep -q '^│1 *│' || fail "ranma health did not list the plugin as loaded"
T send-keys -t s "$BIN lua 'error(\"boom\")'; echo LUA_EXIT=\$?" Enter
wait_for 'LUA_EXIT=1' 8 || fail "a failing ranma lua did not exit 1"
T send-keys -t s clear Enter; sleep 0.3
rm "$CFG/plugin/events.lua"; sleep 0.5

# The settings panel: opened by its action, the bar says SET; an option
# found by filtering, stepped (marked unsaved), saved with w into
# settings.toml, and closed, the panes getting their width back.
T send-keys -t s "$BIN action settings" Enter
wait_for '─ settings ─' 8 || fail "the settings panel did not open"
bar | grep -q ' SET ' || fail "the bar does not say SET while the panel is open ($(bar))"
T send-keys -t s '/'; T send-keys -t s 'dim'; T send-keys -t s Enter; sleep 0.2
T send-keys -t s Right; sleep 0.3
wait_for 'Dim unfocused \*' 4 || fail "stepping an option did not mark it unsaved"
wait_for '1 unsaved' 2 || fail "the panel did not count the unsaved edit"
T send-keys -t s w
for _ in $(seq 1 20); do grep -q 'dim_unfocused = 0.05' "$CFG/settings.toml" 2>/dev/null && break; sleep 0.2; done
grep -q 'dim_unfocused = 0.05' "$CFG/settings.toml" 2>/dev/null || fail "w did not save the edit to settings.toml"
T send-keys -t s Escape
for _ in $(seq 1 20); do screen | grep -q '─ settings ─' || break; sleep 0.2; done
screen | grep -q '─ settings ─' && fail "Esc did not close the panel"
rm "$CFG/settings.toml"; sleep 0.5

# A plugin's screen: opened from a global bind, floated in settings' place
# with its chip on the bar, a row key reaching the plugin, and Esc closing it.
# The pane under it keeps its size.
cat > "$CFG/plugin/screen.lua" <<LUA
ranma.bind("f5", function()
  ranma.screen { title = "agents", status = { "1 needs you", "urgent" }, body = {
    { "heading", "Needs you", count = 1 },
    { "row", id = "api", name = "api · claude", value = { "? 12m", "urgent" },
      keys = { { "a", "answer", function(id) ranma.notify("answered " .. id) end } } },
  } }
end, { global = true })
ranma.bind("f6", function() ranma.pane():badge("agents", "?", "waiting", "urgent") end, { global = true })
ranma.bind("f8", function()
  ranma.pane():watch("smoke-proceed[?]", function(e) ranma.notify("watched " .. e.text) end)
end, { global = true })
ranma.bind("f7", function()
  local p = ranma.pane()
  local h = p:search("https://smoke[.]example/[a-z]+")[1]
  local l = p:link_at(h.line, h.col + 3)
  ranma.tooltip({ line = l.line, col = l.col, span = l.span }, { title = "smoke-tip", lines = { l.url } })
end, { global = true })
LUA
sleep 1
T send-keys -t s 'clear; stty size' Enter
wait_for '^│[0-9][0-9]* [0-9][0-9]*' || fail "stty size printed nothing"
before=$(screen | grep -oE '^│[0-9]+ [0-9]+' | head -1)
T send-keys -t s F5
wait_for '─ agents ─' 8 || fail "a plugin's screen did not open"
bar | grep -q ' AGENTS ' || fail "the bar does not show the screen's chip ($(bar))"
T send-keys -t s a
wait_for 'answered api' 4 || fail "a row key did not reach the plugin"
T send-keys -t s Escape
poll 20 hides screen '─ agents ─' || fail "Esc did not close the plugin's screen"
T send-keys -t s 'clear; echo sized; stty size' Enter
wait_for '^│sized' || fail "stty size printed nothing after the screen closed"
wait_for '^│[0-9][0-9]* [0-9][0-9]*' || fail "stty size printed nothing after the screen closed"
[ "$(screen | grep -oE '^│[0-9]+ [0-9]+' | head -1)" = "$before" ] || fail "the pane under a plugin's screen was resized"
# A tooltip on a link pane:link_at found whole, gone on the next key.
T send-keys -t s 'echo see https://smoke.example/page here' Enter; sleep 0.3
T send-keys -t s F7
wait_for 'smoke-tip' 4 || fail "the tooltip did not show"
screen | grep -q '│ https://smoke.example/page *│' || fail "the tooltip does not carry the whole link"
T send-keys -t s ' '
poll 20 hides screen 'smoke-tip' || fail "a key did not take the tooltip down"
T send-keys -t s BSpace

# A watch hears a prompt that appears after it was set.
T send-keys -t s F8; sleep 0.3
T send-keys -t s 'echo smoke-proceed?' Enter
wait_for 'watched smoke-proceed?' 4 || fail "a watch did not hear the prompt"

# A badge on the focused pane's border, after its title.
T send-keys -t s F6
wait_for '─ ? waiting ─' 4 || fail "a plugin's badge did not show on the border"
rm "$CFG/plugin/screen.lua"; sleep 0.5

# Scripting over the socket: open a pane in the background and get its id,
# read its screen, type into it, and wait for it with its exit status.
T send-keys -t s "P=\$($BIN open -P -d -- 'echo smoke-captured; read x; exit \$x'); sleep 0.5; $BIN capture -p \$P | grep -q smoke-captured && echo CAPTURE-OK; $BIN send -p \$P -e 7; $BIN wait -p \$P; echo WAIT=\$?; $BIN panes | head -1" Enter
wait_for 'CAPTURE-OK' 20 || fail "ranma capture did not read a background pane"
wait_for 'WAIT=7' 20 || fail "ranma send/wait did not return the pane's exit status"
wait_for 'ID *WHERE *PROGRAM' 8 || fail "ranma panes printed no table"
# A popup: a float whose stdout comes back to the caller, with its status.
T send-keys -t s "r=\$($BIN popup -- 'read x </dev/tty; echo popped-\$x; exit 4'); echo \"POPUP=\$r/\$?\"" Enter
wait_for '╭ read x' 20 || wait_for '╭ ' 4 || fail "the popup did not open"
sleep 0.5; T send-keys -t s 'ok' Enter
wait_for 'POPUP=popped-ok/4' 20 || fail "ranma popup did not return the output and status"

# The tmux shim, the way Claude Code's agent teams drive it: a placeholder pane
# split off in the background, named, its process replaced, then killed.
T send-keys -t s "SHIM_MARK=from-caller $BIN tmux-shim -- bash -c 'P=\$(tmux split-window -d -h -l 70% -P -F \"#{pane_id}\" -- cat); tmux select-pane -t \$P -T shimmed; tmux respawn-pane -k -t \$P -- \"echo respawned-ok; printenv SHIM_MARK; printenv TMUX_PANE; sleep 30\"; echo SHIM=\$P; sleep 2; tmux kill-pane -t \$P; tmux -V'" Enter
wait_for '╭ shimmed' 20 || fail "the tmux shim did not open and name a pane"
wait_for 'respawned-ok' 12 || fail "respawn-pane did not replace the pane's process"
# It runs with the environment of the command the shim was started for, and
# TMUX_PANE names the pane itself.
# Waited for, not read once: they are printed by two more processes after
# respawned-ok, which a busy box draws a frame or more later (card c454).
wait_for '│from-caller' 12 || fail "the shim's pane did not get its caller's environment"
wait_for '│%[0-9]' 12 || fail "the shim's pane has no TMUX_PANE of its own"
wait_for 'tmux 3.4' 20 || fail "the shim's pane was not killed, or tmux -V failed"
screen | grep -q '╭ shimmed' && fail "kill-pane left the shim's pane open"

# What a program says past the emulator: an OSC 9 notification is a toast, and
# a command timed by OSC 133 marks reaches the command_finished hook. The
# config is written for this and removed after, so later steps see defaults.
T send-keys -t s "printf '\\033]9;osc-toast-ok\\007'" Enter
wait_for '│ .*osc-toast-ok' 12 || fail "an OSC 9 notification did not show a toast"
cat > "$CFG/init.lua" <<'LUA'
ranma.on("command_finished", function(ev)
  ranma.toast("finished exit=" .. tostring(ev.exit) .. " long=" .. tostring(ev.duration >= 1))
end)
LUA
wait_for 'config reloaded' 8 || fail "the hook config did not load"
T send-keys -t s "printf '\\033]133;C\\007'; sleep 1.2; printf '\\033]133;D;3\\007'" Enter
wait_for 'finished exit=3 long=true' 16 || fail "command_finished did not fire with the status and duration"
rm "$CFG/init.lua"
wait_for 'config reloaded' 8 || true

# A ranma reached from the scratchpad (an ssh started there): `S` holds it as
# a workspace holds one, its workspaces in brackets while it is shown and a
# count while it is hidden, and the inner draws no bar of its own.
T send-keys -t s C-b; sleep 0.3; T send-keys -t s s; sleep 0.6
T send-keys -t s "$BIN" Enter
for _ in $(seq 1 40); do bar | grep -q ' S \[1' && break; sleep 0.25; done
bar | grep -q ' S \[1' || fail "the outer bar does not show the scratchpad's ranma's workspaces ($(bar))"
screen | sed '$d' | grep -q '│ 1[: ]' && fail "the ranma in the scratchpad draws its own bar"
# Hidden (the outer leader: keys go to the inner now), S counts what is inside.
T send-keys -t s C-M-b; sleep 0.3; T send-keys -t s s
for _ in $(seq 1 20); do bar | grep -q ' S\[1\] ' && break; sleep 0.25; done
bar | grep -q ' S\[1\] ' || fail "a hidden scratchpad does not count its ranma's workspaces ($(bar))"
T send-keys -t s C-b; sleep 0.3; T send-keys -t s s
for _ in $(seq 1 20); do bar | grep -q ' S \[1' && break; sleep 0.25; done
bar | grep -q ' S \[1' || fail "showing the scratchpad again did not expand its S ($(bar))"
# Its shell's exit ends it empty: killed with a pane alive, it would leave a
# snapshot for the nested ranma below to offer back.
T send-keys -t s exit Enter
for _ in $(seq 1 20); do bar | grep -q ' S \[' || break; sleep 0.25; done
bar | grep -q ' S \[' && fail "the ranma in the scratchpad did not quit ($(bar))"
T send-keys -t s exit Enter
for _ in $(seq 1 20); do bar | grep -q ' S ' || break; sleep 0.25; done
bar | grep -q ' S ' && fail "the scratchpad did not empty ($(bar))"

# ranma inside ranma: the outer one shows the passthrough hint and passes the
# leader down, so the inner one's WM mode opens and the outer one's does not.
# The inner one as if reached over SSH: its host reaches the outer terminal's
# title, once, however many ranmas pass it out.
# A module both define, saying which side ran it: SSH_CONNECTION is the
# inner's alone.
cat > "$CFG/plugin/where.lua" <<'LUA'
ranma.module("where", { interval = 1, render = function()
  return os.getenv("SSH_CONNECTION") and "where:far" or "where:desk"
end })
ranma.bar { right = { "where", "datetime" } }
LUA
sleep 0.5
T send-keys -t s "SSH_CONNECTION='10.0.0.1 1 10.0.0.2 22' $BIN" Enter
# One bar for both: the outer bar shows the inner's workspaces in brackets,
# and the inner, shown there, draws no bar of its own (see nestbar).
for _ in $(seq 1 40); do bar | grep -q ' \[1' && break; sleep 0.25; done
bar | grep -q ' \[1' || fail "the outer bar does not show the inner's workspaces ($(bar))"
# Its modules replace the outer's of the same name, not beside them.
for _ in $(seq 1 20); do bar | grep -q 'where:far' && break; sleep 0.25; done
bar | grep -q 'where:far' || fail "the outer bar does not show the inner's module ($(bar))"
bar | grep -q 'where:desk' && fail "the outer bar shows its own module beside the inner's ($(bar))"
rm "$CFG/plugin/where.lua"; sleep 0.5
above_bar() { screen | sed '$d'; }
poll 20 hides above_bar '│ 1[: ]' || fail "the inner ranma still draws its own bar"
# The terminal window losing focus is not the inner losing the outer's focus:
# the outer still shows its workspaces, so the inner must not draw its bar
# over its bottom row too (two bars, one above the other).
T send-keys -t s -l $'\e[O'; sleep 0.6
screen | sed '$d' | grep -q '│ 1[: ]' && fail "the window losing focus made the inner ranma draw a second bar"
bar | grep -q ' \[1' || fail "the outer bar stopped showing the inner's workspaces when the window lost focus ($(bar))"
T send-keys -t s -l $'\e[I'; sleep 0.4
# The outer moved away (its own leader, then 2): the holder collapses to
# its name and says how many workspaces the inner has in use. The plain
# workspaces module draws this bar, not nestbar: nothing is expanded.
T send-keys -t s C-M-b; sleep 0.3; T send-keys -t s 2; sleep 0.3; T send-keys -t s Escape
for _ in $(seq 1 20); do bar | grep -Eq ' 1:[a-z]+\[1\] ' && break; sleep 0.25; done
bar | grep -Eq ' 1:[a-z]+\[1\] ' || fail "a collapsed holder does not count the inner's workspaces ($(bar))"
T send-keys -t s M-1
poll 20 shows bar ' \[1' || fail "going back did not expand the holder again ($(bar))"
# The outer's scratchpad over the inner changes nothing under it: the pane
# keeps no border (framing it resized the inner) and the inner keeps its focus
# (told it lost it, the inner drew its own bar). Leaving the scratchpad's shell
# empties it, and an empty scratchpad hides. Fullscreen in the outer, so the
# inner fills it and draws the only frame.
T send-keys -t s C-M-b; sleep 0.3; T send-keys -t s M-Enter; sleep 0.3; T send-keys -t s Escape; sleep 0.6
# Framed by the outer, the inner's own frame sits inside it on the next row.
# Not "a top row without a title": a shell that sets none (Ubuntu's bash, as
# against Arch's /etc/bash.bashrc) leaves the inner's own frame untitled too.
screen | sed -n 2p | grep -q '^│╭' && fail "the inner ranma filling the outer is still framed by it"
T send-keys -t s C-M-b; sleep 0.3; T send-keys -t s s
for _ in $(seq 1 20); do bar | grep -q ' S ' && break; sleep 0.25; done
sleep 0.6
screen | grep -q '^│╭' && fail "the outer framed the inner ranma under its scratchpad"
screen | sed '$d' | grep -q '│ 1[: ]' && fail "the outer's scratchpad made the inner ranma draw its bar"
T send-keys -t s exit Enter
for _ in $(seq 1 20); do bar | grep -q ' \[1' && break; sleep 0.25; done
bar | grep -q ' \[1' || fail "closing the scratchpad did not give the inner its workspaces back ($(bar))"
T send-keys -t s C-M-b; sleep 0.3; T send-keys -t s M-Enter; sleep 0.3; T send-keys -t s Escape; sleep 0.3
HOST=$(uname -n | cut -d. -f1)
for _ in $(seq 1 20); do T display -p -t s '#{pane_title}' | grep -q "^⧉ ranma@$HOST · " && break; sleep 0.25; done
OUTER=$(T display -p -t s '#{pane_title}')
case "$OUTER" in "⧉ ranma@$HOST · "*) ;; *) fail "the outer title does not carry the inner host ($OUTER)" ;; esac
[ "$(printf '%s' "$OUTER" | grep -o 'ranma@' | wc -l)" -eq 1 ] || fail "hosts nested in the title ($OUTER)"
bar | grep -q ' ⧉' || fail "the outer ranma does not show the passthrough hint"
T send-keys -t s C-b; sleep 0.4
# The inner's mode shows after ⧉ in the outer bar; a bare WM would be the outer's.
bar | grep -q '⧉ *WM ' || fail "the leader did not reach the inner ranma ($(bar))"
bar | grep -q '^ WM ' && fail "the outer ranma took the leader"
T send-keys -t s Escape; sleep 0.3
# A pane beside the inner one takes the outer's focus: the outer bar no longer
# shows the inner's workspaces, so the outer labels the inner pane's border
# with them, and the inner still draws no bar of its own (the compact label,
# doc/briefs/done/UNFOCUSED_BAR.md). Closing the pane gives it all back.
T send-keys -t s C-M-b; sleep 0.3; T send-keys -t s t
label() { screen | sed '$d' | grep -E ' \[1[^]]*\] ─╯'; }
for _ in $(seq 1 20); do label >/dev/null && break; sleep 0.25; done
label >/dev/null || fail "the unfocused inner ranma's border carries no label ($(screen | tail -3))"
screen | sed '$d' | grep -q '│ 1[: ]' && fail "the unfocused inner ranma drew its own bar"
# A click on its workspace in the label focuses the inner pane (and goes
# there), never starting a resize of the border it sits on.
LINE=$(screen | grep -n -E ' \[1[^]]*\] ─╯' | head -1)
ROW=${LINE%%:*}
COL=$(LC_ALL=C.UTF-8 bash -c 'p=${1%%\[1*}; echo $(( ${#p} + 2 ))' _ "${LINE#*:}")
T send-keys -t s -l $'\e[<0;'"$COL;$ROW"'M'; T send-keys -t s -l $'\e[<0;'"$COL;$ROW"'m'
for _ in $(seq 1 20); do bar | grep -q ' \[1' && break; sleep 0.25; done
bar | grep -q ' \[1' || fail "a click on the label did not focus the inner ranma ($(bar))"
label >/dev/null && fail "the focused inner ranma's border still carries the label"
# Back to the shell beside it (the outer leader: keys go to the inner now).
T send-keys -t s C-M-b; sleep 0.3; T send-keys -t s Right; sleep 0.3; T send-keys -t s Escape; sleep 0.3
for _ in $(seq 1 20); do label >/dev/null && break; sleep 0.25; done
label >/dev/null || fail "focus did not go back to the shell beside the inner ranma"
T send-keys -t s exit Enter
for _ in $(seq 1 20); do bar | grep -q ' \[1' && break; sleep 0.25; done
bar | grep -q ' \[1' || fail "closing the pane beside it did not give the inner its workspaces back ($(bar))"
label >/dev/null && fail "the inner ranma alone again still carries the label"
T send-keys -t s C-b; sleep 0.2; T send-keys -t s DC; sleep 0.3; T send-keys -t s y
poll 20 hides bar ' ⧉' || fail "the inner ranma did not quit"
# Its bar goes before its server does. The next step's terminal gets server 2
# too, the inner's name, and a `ranma` started while that server is still
# going attaches to it and leaves with it: on macOS runners every time.
poll 40 no_server 2 || fail "the inner ranma's server 2 did not exit"

# A server shown inside itself through another one, as `ssh there` and back
# makes: with none of ranma's variables, which ssh does not carry, so only the
# marks of the terminals tell (DESIGN.md, "A server shown inside itself over
# ssh"). Whichever end closes it, the loop stops, and both servers go on.
FAR="env -u RANMA -u RANMA_PANE -u RANMA_SOCKET $BIN attach"
lscreen() { T capture-pane -p -t l; }
loops() { grep -c 'stopped a loop' "$STATE/ranma/ranma.log" || true; }
loops_are() { [ "$(loops)" = "$1" ]; }
T new-session -d -s l -x 130 -y 30 "bash --norc"
T send-keys -t l "$ENV $BIN attach la" Enter
poll 40 shows lscreen '╭' || fail "server la did not start ($(lscreen))"
T send-keys -t l "$FAR lb" Enter
poll 40 shows lscreen ' \[1:' || fail "server lb did not start inside la ($(lscreen))"
sleep 0.5
# The way back opened last: lb hears its own terminal's mark and lets it go.
T send-keys -t l "$FAR la" Enter
poll 40 loops_are 1 || fail "a server shown inside itself was not noticed ($(lscreen))"
poll 20 shows lscreen 'inside server lb itself' || fail "the terminal sent away does not say why ($(lscreen))"
# The way back open already, then the way there: la's terminal in lb is frozen
# and la, where the typing is, asks which end goes. A key that was on its way
# answers nothing; `r` disconnects the one in lb and keeps the pane.
T send-keys -t l "$FAR lb" Enter
poll 40 shows lscreen 'l close this pane' || fail "a loop closed from the other end was not asked about ($(lscreen))"
sleep 1; T send-keys -t l x; sleep 0.3
shows lscreen 'l close this pane' || fail "a stray key answered the loop question"
T send-keys -t l r
poll 40 loops_are 2 || fail "r did not disconnect the far side ($(lscreen))"
poll 20 shows lscreen 'inside server la itself' || fail "the terminal in lb does not say why ($(lscreen))"
sleep 1
loops_are 2 || fail "one loop was cut more than once ($(loops))"
grep -q 'a terminal left: sent away, it was in a loop' "$STATE/ranma/ranma.log" || fail "the log does not say why the terminal left"
T send-keys -t l "echo still-\$((40+2))" Enter
poll 20 shows lscreen 'still-42' || fail "the servers do not take keys after the loop ($(lscreen))"
# The same loop again, answered with `l`: la's pane goes, lb stays.
T send-keys -t l "$FAR la" Enter
poll 40 loops_are 3 || fail "the way back was not noticed again ($(lscreen))"
$ENV RANMA_SOCKET="$RT/ranma/la.sock" "$BIN" open -d --workspace 5 -- 'exec cat' >/dev/null
T send-keys -t l "$FAR lb" Enter
poll 40 shows lscreen 'l close this pane' || fail "the loop was not asked about again ($(lscreen))"
sleep 1; T send-keys -t l l
la_panes() { $ENV RANMA_SOCKET="$RT/ranma/la.sock" "$BIN" panes --json; }
poll 40 hides la_panes '"id":1[,}]' || fail "l did not close the pane ($(la_panes))"
[ -S "$RT/ranma/lb.sock" ] || fail "closing the pane here took server lb with it"
$ENV $BIN kill lb >/dev/null; $ENV $BIN kill la >/dev/null
poll 40 no_server lb || fail "server lb did not quit"
poll 40 no_server la || fail "server la did not quit"
T kill-session -t l

# The daemon: a second terminal gets its own server (the first one is shown),
# detaching and closing the terminal both leave it running, and the next
# `ranma` finds it again with its shell as it was.
T new-session -d -s d -x 100 -y 20 "bash --norc"
sleep 0.3
# As if over SSH: the title names this host.
T send-keys -t d "$ENV SSH_CONNECTION='10.0.0.1 1 10.0.0.2 22' $BIN" Enter
dscreen() { T capture-pane -p -t d; }
dtitle() { T display -p -t d '#{pane_title}'; }
poll 40 shows dtitle "^⧉ ranma@$HOST" ||
  fail "the title of an SSH client does not name the host ($(dtitle)); its terminal: $(dscreen | grep -v '^$' | tail -5)"
poll 40 shows dscreen -E '[$#] *│$' || fail "server 2's shell showed no prompt ($(dscreen | head -3))"
# This server 2 is not the first: the inner ranma above was server 2 too, in
# the same state directory, and was quit with leader Delete, y, with a pane
# open. A quit asked for is not offered back (card c517): an offer would take
# every key while open, and the first key typed here answered it "not now",
# which read as a lost key (`cho daemon-marker`, card c489). Its snapshot is
# set aside for the `restore` action instead.
sleep 1
dscreen | grep -q 'bring back the last session?' &&
  fail "a server quit on purpose was offered back ($(dscreen | head -8))"
[ -f "$STATE/ranma/servers/2.last.toml" ] || fail "the quit server 2's snapshot was not set aside"
T send-keys -t d 'echo daemon-marker' Enter
# The marker as printed, on a line of its own: the typed line holds it too.
poll 20 shows dscreen -E '│daemon-marker *│' || fail "typing did not reach server 2 ($(dscreen | head -3))"
T send-keys -t d C-b d
poll 20 shows dscreen '\[ranma 2: detached\]' || fail "leader d did not detach server 2 ($(dscreen | tail -3))"
T send-keys -t d "clear; $ENV $BIN" Enter
poll 40 shows dscreen 'daemon-marker' || fail "reattaching did not bring back server 2's screen"
# The server switcher: from a new server 3, leader S and pick 2 moves this
# terminal there without leaving it; detaching then names the server reached.
T send-keys -t d C-b d
poll 20 shows dscreen '\[ranma 2: detached\]' || fail "leader d did not detach server 2 again ($(dscreen | tail -3))"
T send-keys -t d "clear; $ENV $BIN attach 3" Enter
for _ in $(seq 1 40); do dscreen | grep -q '╭' && break; sleep 0.25; done
dscreen | grep -q 'daemon-marker' && fail "server 3 started with server 2's screen"
T send-keys -t d C-b S
switcher() { shows dscreen '─ servers ─' && shows dscreen 'move here'; }
poll 20 switcher ||
  fail "leader S did not open the server switcher ($(dscreen | tail -3))"
T send-keys -t d 2; sleep 0.3; T send-keys -t d Enter
poll 40 shows dscreen 'daemon-marker' || fail "picking server 2 did not bring its screen"
T send-keys -t d 'echo switched-marker' Enter
poll 20 shows dscreen 'switched-marker' || fail "keys did not follow the terminal to server 2"
T send-keys -t d C-b d
poll 20 shows dscreen '\[ranma 2: detached\]' || fail "after the switch, detaching did not name server 2 ($(dscreen | tail -3))"
$ENV $BIN ls | grep -q '^3 *detached' || fail "the server left behind did not stay, detached ($($ENV $BIN ls))"
$ENV $BIN kill 3; sleep 0.5
T kill-session -t d; sleep 0.8
servers() { $ENV $BIN ls 2>/dev/null; }
poll 20 shows servers '^2 *detached' || fail "server 2 did not survive its terminal closing ($($ENV $BIN ls))"

# After a reboot: a fresh server finds the snapshot a server of its name left,
# sets it aside, and asks. Enter brings the panes back with each command typed
# and waiting on its prompt, not run; the new server's first shell takes the
# first place, started again in its directory.
mkdir -p "$STATE/ranma/servers"
cat > "$STATE/ranma/servers/rs.toml" <<'TOML'
version = 1
saved = 0
active = "main"

[[sessions]]
name = "main"
current = 1

[[sessions.workspaces]]
n = 1

[sessions.workspaces.layout]
split = "horizontal"

[[sessions.workspaces.layout.children]]
cwd = "/dev"

[[sessions.workspaces.layout.children]]
cwd = "/tmp"
command = "echo restored-$((6 * 7))"
TOML
T new-session -d -s r -x 100 -y 20 "bash --norc"
sleep 0.3
rscreen() { T capture-pane -p -t r; }
T send-keys -t r "$ENV $BIN attach rs" Enter
for _ in $(seq 1 40); do rscreen | grep -q 'bring back the last session' && break; sleep 0.25; done
rscreen | grep -q '2 panes in 1 session' || fail "a fresh server did not offer its snapshot ($(rscreen | tail -4))"
[ -f "$STATE/ranma/servers/rs.last.toml" ] || fail "the snapshot was not set aside"
T send-keys -t r w
for _ in $(seq 1 40); do rscreen | grep -q 'echo restored-\$((6 \* 7))' && break; sleep 0.25; done
rscreen | grep -q 'echo restored-\$((6 \* 7))' || fail "the restored command is not waiting on its prompt ($(rscreen | tail -4))"
rscreen | grep -q 'restored-42' && fail "w ran a restored command"
[ "$(rscreen | grep -c '╭')" -ge 1 ] && [ "$(rscreen | head -1 | grep -o '╭' | wc -l)" -eq 2 ] ||
  fail "the restore did not lay out two panes side by side ($(rscreen | head -1))"
$ENV $BIN kill rs; sleep 0.5
T kill-session -t r; sleep 0.3

# Two terminals on one server: attaching by name shares it. Both are sent the
# screen, either one types into it, the screen takes the size of the one last
# typed in, and one detaching leaves the other; --steal sends the other away.
T new-session -d -s e1 -x 100 -y 20 "bash --norc"
T new-session -d -s e2 -x 80 -y 16 "bash --norc"
sleep 0.3
e1() { T capture-pane -p -t e1; }
e2() { T capture-pane -p -t e2; }
T send-keys -t e1 "$ENV $BIN attach 2" Enter
for _ in $(seq 1 40); do e1 | grep -q '╭' && break; sleep 0.25; done
T send-keys -t e2 "$ENV $BIN attach 2" Enter
for _ in $(seq 1 40); do e2 | grep -q 'daemon-marker' && break; sleep 0.25; done
e2 | grep -q 'daemon-marker' || fail "a second terminal attaching did not get the screen ($(e2 | tail -3))"
e1 | grep -q 'taken over' && fail "attaching by name took the server from the first terminal"
$ENV $BIN ls | grep -q '^2 *attached×2' || fail "ls does not count both terminals ($($ENV $BIN ls))"
T send-keys -t e2 'clear; echo W$(tput cols)W' Enter
poll 20 shows e1 -E 'W7[0-9]W' || fail "the first terminal did not see the second one's typing at its size ($(e1 | grep W))"
T send-keys -t e1 'clear; echo W$(tput cols)W' Enter
poll 20 shows e1 -E 'W9[0-9]W' || fail "typing in the first terminal did not take the screen back to its size ($(e1 | grep W))"
# The smaller terminal, not driving, sees the screen cut off at its edge. With
# autowrap on, every row too long for it ran onto the next and scrolled the
# top border away.
e2 | head -1 | grep -q '^╭' || fail "a smaller terminal wraps the driver's rows instead of cutting them ($(e2 | head -2))"
# The pointer crossing the other terminal (a desk seen through VNC) is nobody
# there: it does not take the screen, which would leave the first terminal
# showing it in a corner, its own bar row empty.
T send-keys -t e2 -l $'\e[<35;20;10M'; sleep 0.8
e1 | tail -1 | grep -q '[0-9]:[0-9]' || fail "the pointer moving over the other terminal took the screen ($(e1 | tail -1))"
T send-keys -t e2 C-b d
poll 20 shows e2 '\[ranma 2: detached\]' || fail "leader d in the second terminal did not detach it ($(e2 | tail -3))"
e1 | grep -q '╭' || fail "the second terminal detaching took the first one with it"
$ENV $BIN ls | grep -q '^2 *attached ' || fail "one terminal left, ls does not say attached ($($ENV $BIN ls))"
T send-keys -t e2 "clear; $ENV $BIN attach --steal 2" Enter
poll 40 shows e1 '\[ranma 2: taken over by another terminal\]' || fail "--steal did not send the first terminal away ($(e1 | tail -3))"
T kill-session -t e1; T kill-session -t e2; sleep 0.8
$ENV $BIN kill 2
poll 20 hides servers '^2 ' || fail "ranma kill 2 left it running"

# A resize that arrives in the same instant as input is still a resize.
# crossterm drops the signal when one wakeup has both, and an outer ranma
# framing a nested pane for its scratchpad sends exactly that (the resize and a
# focus report), over SSH in one burst. Stopping the client while both arrive
# puts them in one wakeup. The bar must then be the terminal's width, its
# clock whole: drawn at the old width it is short, or cut with a stray digit.
T new-session -d -s w -x 120 -y 30 "exec $ENV $BIN attach 6"
for _ in $(seq 1 40); do T capture-pane -p -t w | grep -q '╭' && break; sleep 0.25; done
lost=0
for i in $(seq 1 10); do
  cols=$((90 + i % 2 * 20))
  cp=$(T display -p -t w '#{pane_pid}')
  kill -STOP "$cp"
  T resize-window -t w -x "$cols" -y 30 \; send-keys -t w -H 1b 5b 4f
  sleep 0.2
  kill -CONT "$cp"
  sleep 0.6
  wbar=$(T capture-pane -p -t w | tail -1)
  { [ ${#wbar} -eq "$cols" ] && echo "$wbar" | grep -Eq '[0-9]{2}:[0-9]{2}$'; } || lost=$((lost + 1))
done
[ "$lost" -eq 0 ] || fail "$lost of 10 resizes that came with input were lost ($(T capture-pane -p -t w | tail -1))"
T kill-session -t w; sleep 0.5
$ENV $BIN kill 6; sleep 0.5

# The mobile view follows the terminal driving the screen: a phone
# (RANMA_MOBILE=1) joining changes nothing, typing on it brings the touch
# toolbar, typing at the desk takes it away. The toolbar, profile and hook
# are mobile.ranma's shape, declared here because the smoke loads no plugins;
# the click that takes the screen is unit-tested (tmux cannot send a tap).
MCFG=$(mktemp -d)
cat > "$MCFG/init.lua" <<'LUA'
ranma.toolbar("touch", { size = "large", buttons = {
  { "≡", "pane_menu" }, { "+", "new_pane" }, { "✕", "close_pane" } } })
ranma.profile("mobile", { set = { layout = "monocle" }, toolbars = { "touch" } })
ranma.on("driver_change", function(c) ranma.use_profile(c.mobile and "mobile" or nil) end)
LUA
MENV="${ENV/RANMA_CONFIG_DIR=$CFG/RANMA_CONFIG_DIR=$MCFG}"
T new-session -d -s m1 -x 100 -y 20 "bash --norc"
T new-session -d -s m2 -x 52 -y 34 "bash --norc"
sleep 0.3
m1() { T capture-pane -p -t m1; }
m2() { T capture-pane -p -t m2; }
T send-keys -t m1 "$MENV $BIN attach 4" Enter
for _ in $(seq 1 40); do m1 | grep -q '╭' && break; sleep 0.25; done
T send-keys -t m2 "$MENV RANMA_MOBILE=1 $BIN attach 4" Enter
sleep 1.5
m2 | grep -q '✕' && fail "a phone joining took the screen ($(m2 | tail -3))"
T send-keys -t m2 'echo phone' Enter
poll 20 shows m2 '≡.*✕' || fail "typing on the phone did not bring the touch toolbar ($(m2 | tail -4))"
T send-keys -t m1 'echo desk' Enter
poll 20 hides m1 '✕' || fail "typing at the desk did not take the touch toolbar away ($(m1 | tail -3))"
T kill-session -t m1; T kill-session -t m2; sleep 0.8
$ENV $BIN kill 4; sleep 0.5
rm -rf "$MCFG"

# A profile holds across an upgrade: a server is upgraded far more often than
# it is started, so one that went back to none each time made the `profile`
# setting and every switch last only until the next install (card c477). With a
# setup, so what the setup made has to be loaded again too, and started by the
# setting, so the start is driven here as well. A switch to none holds as well:
# the setting is for a start, and does not come back at an upgrade.
PCFG=$(mktemp -d)
cat > "$PCFG/init.lua" <<'LUA'
ranma.profile("kept", { setup = function()
  ranma.module("marker", { render = function() return "SETUP-RAN" end })
  ranma.bar { left = { "marker" } }
end })
ranma.set { profile = "kept" }
LUA
PENV="${ENV/RANMA_CONFIG_DIR=$CFG/RANMA_CONFIG_DIR=$PCFG}"
pscreen() { T capture-pane -p -t p; }
pwait() { for _ in $(seq 1 60); do pscreen | grep -q -- "$1" && return 0; sleep 0.25; done; return 1; }
pupgrade() {
  $PENV $BIN upgrade 7 >/dev/null || fail "ranma upgrade with a profile failed"
  pwait 'ranma upgraded' || fail "no toast after the upgrade with a profile ($(pscreen | tail -3))"
}
T new-session -d -s p -x 100 -y 20 "exec $PENV $BIN attach 7"
pwait 'SETUP-RAN' || fail "a new server did not start in its profile ($(pscreen | tail -2))"
pupgrade
pscreen | grep -q 'SETUP-RAN' || fail "an upgrade dropped the profile in use ($(pscreen | tail -2))"
$PENV RANMA_SOCKET=$RT/ranma/7.sock $BIN action profile none
for _ in $(seq 1 40); do pscreen | grep -q 'SETUP-RAN' || break; sleep 0.25; done
pscreen | grep -q 'SETUP-RAN' && fail "profile none kept the profile's bar ($(pscreen | tail -2))"
sleep 3.5 # the last upgrade's toast, so the next one is not read for it
pupgrade
pscreen | grep -q 'SETUP-RAN' && fail "an upgrade put the start profile back over none ($(pscreen | tail -2))"
T kill-session -t p; sleep 0.5
$PENV $BIN kill 7; sleep 0.5
rm -rf "$PCFG"

# After a reboot: a shutdown hangs up every shell, often before the server
# itself is told to end, and the server used to see its panes go, end empty
# and remove its own snapshot, so nothing was ever offered back. Its shells
# hung up with nobody typing, the snapshot stays; a fresh server of the name
# asks with its keys shown, and Enter brings both panes back, the first shell
# in the first pane's directory.
RSOCK="$RT/ranma/9.sock"
hscreen() { T capture-pane -p -t "$1"; }
hwait() { for _ in $(seq 1 60); do hscreen "$1" | grep -q -- "$2" && return 0; sleep 0.25; done; return 1; }
hserver() {
  for p in $(ranma_pids); do
    if proc_cmd "$p" | grep -q 'server --name 9' &&
      proc_env "$p" | grep -qx "XDG_RUNTIME_DIR=$RT"; then
      echo "$p"
    fi
  done | tail -1
}
T new-session -d -s h -x 120 -y 30 "exec $ENV $BIN attach 9"
# Server 9's first pane, waited for: the socket is there before any pane is,
# and a list read in between is only its heading.
first_pane() {
  R1=$($ENV RANMA_SOCKET=$RSOCK $BIN panes 2>/dev/null | awk 'NR==2 { sub(/\*/, "", $1); print $1 }') || true
  [ -n "$R1" ]
}
poll 40 first_pane || fail "server 9 opened no pane"
$ENV RANMA_SOCKET=$RSOCK $BIN send -p "$R1" -e 'cd /usr'
R2=$($ENV RANMA_SOCKET=$RSOCK $BIN open -P --cwd /bin)
$ENV RANMA_SOCKET=$RSOCK $BIN send -p "$R2" -e 'sleep 300'
SNAP="$STATE/ranma/servers/9.toml"
for _ in $(seq 1 60); do grep -q 'sleep 300' "$SNAP" 2>/dev/null && grep -q '"/usr"' "$SNAP" && break; sleep 0.25; done
grep -q 'sleep 300' "$SNAP" 2>/dev/null || fail "server 9 wrote no snapshot with its panes"
T kill-session -t h
RP=$(hserver)
for c in $(pgrep -P "$RP"); do kill -HUP "$c"; done
for _ in $(seq 1 40); do [ -z "$(hserver)" ] && break; sleep 0.25; done
[ -z "$(hserver)" ] || fail "server 9 outlived its shells"
grep -q 'sleep 300' "$SNAP" 2>/dev/null || fail "the shells hanging up removed the snapshot"
T new-session -d -s h -x 120 -y 30 "exec $ENV $BIN attach 9"
hwait h 'bring back the last session' || fail "a fresh server 9 offered nothing ($(hscreen h | tail -3))"
hscreen h | grep -q '↵ restore' || fail "the restore offer shows no keys ($(hscreen h | head -8))"
T send-keys -t h Enter
hwait h 'restored 2 panes' || fail "Enter did not restore both panes ($(hscreen h | tail -2))"
[ "$($ENV RANMA_SOCKET=$RSOCK $BIN panes | tail -n +2 | wc -l | tr -d ' ')" = 2 ] ||
  fail "restore made other than two panes ($($ENV RANMA_SOCKET=$RSOCK $BIN panes))"
for _ in $(seq 1 40); do $ENV RANMA_SOCKET=$RSOCK $BIN panes | grep -q ' sleep ' && break; sleep 0.25; done
$ENV RANMA_SOCKET=$RSOCK $BIN panes | grep -q ' sleep ' ||
  fail "Enter restored without running the commands ($($ENV RANMA_SOCKET=$RSOCK $BIN panes))"
first_pane || fail "server 9 lists no pane after the restore"
[ "$($ENV RANMA_SOCKET=$RSOCK $BIN lua "return ranma.pane($R1):cwd()")" = '"/usr"' ] ||
  fail "the first shell did not start again in /usr"
T kill-session -t h; sleep 0.3
$ENV $BIN kill 9; sleep 0.5

# A plain ssh in the focused pane (no ranma on the other side) names where it
# went. A program built here and called ssh, which sleeps: its name is ssh and
# its argv a real ssh's. Not a link to python, which macOS's python3 re-execs
# as a binary called Python.
FAKE=$(mktemp -d)
printf '#include <unistd.h>\nint main(void) { sleep(60); return 0; }\n' > "$FAKE/ssh.c"
cc -o "$FAKE/ssh" "$FAKE/ssh.c" || fail "no C compiler for the fake ssh"
T send-keys -t s "$FAKE/ssh -c aes128-ctr me@fakehost" Enter
for _ in $(seq 1 20); do T display -p -t s '#{pane_title}' | grep -q '^⧉ ranma@fakehost' && break; sleep 0.25; done
T display -p -t s '#{pane_title}' | grep -q '^⧉ ranma@fakehost' ||
  fail "a running ssh does not name its host ($(T display -p -t s '#{pane_title}'))"
# The workspace is named for it too: 1:fakehost, not 1:ssh.
for _ in $(seq 1 20); do bar | grep -Eq ' [0-9]+:fakehost ' && break; sleep 0.25; done
bar | grep -Eq ' [0-9]+:fakehost ' || fail "the workspace is not named for the ssh destination ($(bar))"
T send-keys -t s C-c; sleep 1.2
T display -p -t s '#{pane_title}' | grep -q '^⧉ ranma@' &&
  fail "the host stayed in the title after ssh ended ($(T display -p -t s '#{pane_title}'))"
rm -r "$FAKE"

# Help lists the binds and filters them.
T send-keys -t s C-b '?'; sleep 0.3
wait_for '? keys   : commands' || fail "help did not open"
T send-keys -t s 'copy_m'
wait_for 'ctrl+b \[ *copy_mode' 20 || fail "help did not filter to copy_mode"
T send-keys -t s Escape; sleep 0.3

# Search the history and copy the match to the clipboard (OSC 52).
T send-keys -t s 'echo needle-7x; seq 1 50' Enter; sleep 0.5
T send-keys -t s C-b /; sleep 0.2
T send-keys -t s 'needle-7'; sleep 0.3
T send-keys -t s Enter; sleep 0.2
T send-keys -t s y
poll 20 buffer_is needle-7 || fail "search + yank did not reach the clipboard"

# Anchored, up in the scrollback: alacritty's own search gave up on `^` past
# the first line it read, so this found nothing. 150 also ends 1150 and
# starts 1500, which an anchor that held only half would take.
T send-keys -t s 'seq 1 1600' Enter; sleep 0.8
T send-keys -t s C-b /; sleep 0.2
T send-keys -t s '^150$'; sleep 0.5
T send-keys -t s Enter; sleep 0.2
T send-keys -t s y
poll 20 buffer_is 150 || fail "an anchored search did not reach the scrollback ($(T show-buffer 2>/dev/null))"

# A match on the pane's bottom row (the line just typed): the prompt moves to
# the top row instead of covering it, and the prompt's row holds the query
# alone, not the rest of the line it was drawn over.
T send-keys -t s 'clear; seq 1 80; printf bottom-mark-9' Enter; sleep 0.5
T send-keys -t s C-b /; sleep 0.2
T send-keys -t s 'bottom-mark'; sleep 0.3
# The matched line itself, starting at the pane's left edge: not the prompt's
# row, which (before the fix) read ?bottom-mark-9... from the line under it.
screen | grep -Eq '[│|]bottom-mark-9' || fail "the search prompt covered the line it matched"
screen | grep -Eq '[/?]bottom-mark +[│|]' || fail "the line under the search prompt showed through it ($(screen | grep -E '[/?]bottom-mark'))"
T send-keys -t s Escape; sleep 0.3

# A new session, then its only shell exits: the session ends, main comes back.
T send-keys -t s C-b N
poll 20 shows bar '^2 ' || fail "new session not shown in the bar"
T send-keys -t s 'exit' Enter
wait_for 'session 2 ended' || fail "an emptied session did not end"
bar | grep -Eq '^ 1[: ]' || fail "not back on main after the session ended"

# The pane menu: a right click in a shell opens it at the pointer; picking
# Float floats the pane, and Tile from the same menu puts it back.
T send-keys -t s -l $'\e[<2;30;10M'; sleep 0.1; T send-keys -t s -l $'\e[<2;30;10m'
poll 20 shows screen -E '│▌? *Float' || fail "a right click did not open the pane menu"
T send-keys -t s Enter; sleep 0.5
T send-keys -t s -l $'\e[<2;30;10M'; sleep 0.1; T send-keys -t s -l $'\e[<2;30;10m'
poll 20 shows screen -E '│▌? *Tile' || fail "the menu of a floated pane does not offer Tile"
T send-keys -t s Enter; sleep 0.5

# URL hints: a link printed in the pane gets a label; typing it copies the link.
T send-keys -t s 'clear; echo "docs at https://example.com/smoke-link, see"' Enter; sleep 0.4
T send-keys -t s C-b o
poll 20 shows bar ' LINK ' || fail "hints did not open ($(bar))"
screen | grep -q 'docs at attps://' || fail "no label over the link"
T send-keys -t s a
poll 20 buffer_is https://example.com/smoke-link ||
  fail "typing the label did not copy the link ($(T show-buffer 2>/dev/null))"
# Waited for, not read once: the copy reaches tmux's buffer a frame before
# the bar that drops LINK is drawn.
poll 20 hides bar ' LINK ' || fail "hints stayed open after a pick"

# Upgrading in place: the server exec's its binary again, keeping every
# shell, its screen and its state, and the terminal stays attached.
T send-keys -t s 'UPG=kept-across; echo before-upgrade' Enter; sleep 0.4
PID0=$(server_pid)
[ -n "$PID0" ] || fail "no ranma server process found before the upgrade"
$ENV $BIN upgrade 1 >/dev/null || fail "ranma upgrade failed"
wait_for 'ranma upgraded' 20 || fail "no toast after the upgrade"
# The pane keeps its title (the prompt's `user@host:dir`), read before any
# key reaches the shell, whose next prompt would set it again: an adopted
# terminal that did not know its title announced a reset when its options
# were set, so every title was gone after an upgrade, the `⧉ ranma` an outer
# ranma reads among them (2026-11-05).
# Asked of this server's own socket: RANMA_SOCKET from the environment
# would ask the ranma this script happens to run inside.
PANES="$ENV RANMA_SOCKET=$RT/ranma/1.sock $BIN panes"
$PANES | grep -q "$USER@" ||
  fail "the pane's title was lost across the upgrade ($($PANES 2>&1 | tr '\n' ' '))"
PID1=$(server_pid)
[ "$PID1" = "$PID0" ] || fail "the upgrade changed the server's process ($PID0 before, '$PID1' after)"
screen | grep -q 'before-upg' || fail "the screen was not kept across the upgrade"
T send-keys -t s 'echo "after-$UPG"' Enter
wait_for 'after-kept-across' 10 || fail "the shell did not survive the upgrade"

# A full-screen program that redraws only when its size changes, as ssh only
# passes a resize on when the size differs: after an upgrade it must still be
# made to draw again (a bare SIGWINCH left a ranma across ssh blank).
LAZY=$(mktemp)  # python runs it without a .py; BSD mktemp has no --suffix
cat > "$LAZY" <<'PY'
import os, signal, sys, time
def draw():
    c, r = os.get_terminal_size()
    sys.stdout.write("\x1b[2J\x1b[H" + "lazy-%dx%d\r\n" % (c, r)); sys.stdout.flush()
last = os.get_terminal_size()
def winch(*_):
    global last
    if os.get_terminal_size() != last:
        last = os.get_terminal_size(); draw()
signal.signal(signal.SIGWINCH, winch)
sys.stdout.write("\x1b[?1049h"); draw()
while True: time.sleep(1)
PY
T send-keys -t s "python3 $LAZY" Enter
wait_for 'lazy-' 10 || fail "the lazy program did not start"
LAZY_SIZE=$(screen | grep -o 'lazy-[0-9]*x[0-9]*' | head -1)
$ENV $BIN upgrade 1 >/dev/null || fail "ranma upgrade with a full-screen program failed"
sleep 1.5
poll 20 shows screen -- "$LAZY_SIZE" ||
  fail "a full-screen program was not redrawn at its size after the upgrade (want $LAZY_SIZE)"
T send-keys -t s C-c; sleep 0.3
rm -f "$LAZY"

# Resize the host: both panes follow.
T resize-window -t s -x 90 -y 24
narrow() { [ "$(screen | head -1 | wc -m)" -le 91 ]; }
poll 20 narrow || fail "layout did not follow the host resize"
# An upgrade after a resize comes back at the size the terminal has now, not
# the one it attached with: drawn at the old size, borders doubled and text
# went missing at the edges.
$ENV $BIN upgrade 1 >/dev/null || fail "ranma upgrade after a resize failed"
sleep 1.5
poll 20 narrow || fail "the upgrade drew at the size before the resize"
bar | grep -Eq '^ 1[: ]' || fail "the bar is not on the last row after the upgrade ($(bar))"

# Closing both shells ends ranma cleanly.
T send-keys -t s 'exit' Enter
sleep 0.5
T send-keys -t s 'exit' Enter
wait_for 'RANMA_EXIT=0' || fail "ranma did not exit cleanly"
echo "smoke: ok"
