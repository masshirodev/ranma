# Brief: the bar on the left or right side

Repository: https://github.com/masshirodev/ranma (public). It's my repository
and my GitHub account is connected to claude.ai, so attach it to this session
yourself with read-only access (you never need to write to it), then make a
shallow clone and read the code. A plain `git clone` or `gh` has no
credentials here, so don't start there. If attaching is refused, ask me once
to approve it rather than designing from this brief alone, and ask me for the
files only if that fails too.

Read first:

- `doc/CONFIG.md`, "The bar" (modules, groups, priorities, the large bar) and
  "Themes" (every `bar.*` key and colour role).
- `src/chrome.rs`: how the screen is divided between bar, toolbars and panes.
- `src/bar.rs` and `draw_bar` in `src/render.rs`: how the one-row bar is laid
  out and drawn today.
- `doc/DESIGN.md`, on the bar, the nested bar and tooltips.
- `doc/briefs/done/NESTED_BAR.md`, `UNFOCUSED_BAR.md` and `MOBILE_VIEW.md`:
  earlier designs this one has to sit beside.

## What ranma is

ranma is a tiling window manager that runs inside a terminal: panes (each a
shell or a program), workspaces, and a bar. Everything it draws is **terminal
cells**: a grid of characters, each with a foreground and a background colour
and bold, dim, italic, underline or reverse. There are no pixels, fonts or
images, text cannot be rotated, and a cell is about twice as tall as it is
wide. Icons are Nerd Font characters, one or two cells wide.

## The problem

`bar.position` is `top`, `bottom` or `hidden`. On a wide monitor rows are
scarce and columns are plentiful, so people want the bar on the `left` or
`right`. The bar is laid out as one line of text, so it can't simply be turned
on its side.

## Two kinds of user, three behaviours

1. **Rail.** A narrow strip, about 3 to 6 cells, always that width. Icons and
   short values; long text is not shown. Pointing at a module shows its full
   text in a tooltip beside the rail.
2. **Sidebar.** A full-width side panel, about 18 to 30 cells. Modules look
   much as they do in today's bar, with names readable, and several short
   modules may share a line.
3. **Rail that opens.** A rail that becomes the sidebar while the pointer is
   on it and shrinks back when it leaves, as Firefox's vertical tabs do.

They should read as one component at different widths, not three.

## What is already decided

- `left`, `center` and `right` in `ranma.bar` become the top, middle and bottom
  of a side bar, so an existing config works without edits.
- **Opening on hover draws over the panes.** It never resizes them: every
  resize makes the programs inside redraw, and the pointer crosses this edge
  all day. Panes are laid out beside the rail's width at all times.
- On a terminal too narrow for it, the bar goes back to the bottom as one row.
- Everything on hover needs the mouse. With `mouse = "off"`, or over a terminal
  that reports no pointer, the rail must still be usable on its own.
- No animation: the rail is closed in one frame and open in the next.

## What must be designed

1. **The rail's modules.** My starting point: a module is its icon with its
   value written normally underneath, such as a load icon over `0.4`. Show
   what happens to a value wider than the rail (`24.1G`, `100%`), and to a
   module that has no icon, which is every plugin's module today.
2. **The time, vertically.** I'd like it drawn downwards, one character per
   row (`1`, `0`, `4`, `5`). Also draw the two-row form (`10` over `45`),
   compare how many rows each costs, and say where the date goes.
3. **Workspaces on the rail.** Number, program icon, or both; and the current,
   occupied, empty, urgent and "printed while hidden" states, plus the
   scratchpad `S`. They must read without the name.
4. **The focused pane's title.** It is the centre module by default and the
   longest text in the bar. Decide whether the rail shows it at all.
5. **Messages.** `ranma.notify` and errors take the bar's centre today. Say
   where they go on a rail, where they don't fit.
6. **The mode.** ` WM `, ` COPY `, ` SEARCH ` must be noticeable on a rail
   without reading small text.
7. **The tooltip.** Beside the rail, level with its module. Say what it holds
   and how it looks next to today's plugin tooltips. Does a rail that opens
   still need it?
8. **The sidebar's lines.** When modules share a line and when one takes a
   line of its own; how a group (`{ "cpu", "mem", style = "sys" }`) looks; how
   long names are cut.
9. **Shapes.** Pills have rounded caps and the powerline look has arrows, both
   pointing sideways. Show what each becomes when modules are stacked, in the
   rail and in the sidebar.
10. **The edge against the panes.** A rule, a ground colour or nothing, for
    the closed bar and for the open one lying over a pane's text.
11. **Opening and closing.** How long the pointer rests before it opens, how
    long after leaving it closes, and how to avoid it opening when the pointer
    is only passing. Say whether a key should open it too.
12. **Too few rows.** The order in which things give way. Modules already have
    a `priority`; a module without one is cut but never dropped. On a rail
    there is nothing to cut, so say what happens instead.
13. **A ranma inside ranma.** Today's bar shows ` 1 [1:nvim 2:logs] ` for a
    ranma reached over ssh. Design this for the sidebar (an indented list?)
    and for the rail. The inner ranma may have its bar on another side.

## Constraints

- **Sizes:** 80x24, 120x35 and 250x70. Widths: a rail of 4, a sidebar of 24;
  say if other defaults are better.
- **Both sides.** The right side should mirror the left only where that helps.
- **Colours:** the theme's existing roles only (`bar_fg`, `bar_bg`, `bar_dim`,
  `bar_accent`, `module_bg`, `separator`, `mode_*`, `ws_*`, and the theme's
  `[roles]`). Themes follow the wallpaper, so rest on roles, not hues. If a new
  role is needed, name it and give its default as an existing one.
- **Without a Nerd Font** the rail must still make sense. Show the fallback.
- **Clicks** keep working as in today's bar: a click on a workspace goes there,
  and a module's `on_click` runs.
- The touch toolbar and the large (three-row) bar are for phones. The side bar
  does not need a large form; say where a toolbar goes if both are set.

## What to draw

Use this bar: mode, session and workspaces (`1:zsh`, `2:nvim` current,
`3:logs` urgent, `4:vps` holding a ranma with `1:nvim 2:logs`) at the top; the
title in the middle; `net`, `disk`, `git` (`main +2`), `cpu 12%`, `mem 24.1G`
and `Mon 14 Dec 10:45` at the bottom.

1. The rail at 120x35 on the left, with two panes beside it.
2. The same rail with a tooltip showing.
3. The same rail open over the panes.
4. The sidebar at 250x70, on the left and on the right.
5. The rail and the sidebar at 80x24, showing what gave way.
6. The rail in WM mode, and with an error message up.
7. Pills, powerline and plain shapes, at both widths.
8. The rail without a Nerd Font.

## What I would like back

1. Those boards, as exact cells.
2. The colour role of every part.
3. The theme and config keys you propose, with names, values and defaults:
   the widths, opening on hover, a module's icon and its rail form.
4. The order in which things give way as rows run out.
5. Anything this brief gets wrong.

## Out of scope

Bars on two sides at once, dragging the bar's edge to resize it, and how
ranmas talk to each other.

## Finishing

Before you finish, render every page and board you drew, at each width and
theme the brief asks for, and look at the result. Fix anything cut off,
overlapping, empty or unreadable, then render it again. Don't call a board done
from its markup alone.

When the design is done, append ` [finished]` to its title and close the page
with the line `Status: finished`.
