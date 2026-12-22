//! One bar for nested ranmas (design: `doc/briefs/done/NESTED_BAR.md` and its
//! handoff): the outermost bar shows the workspaces of the ranmas inside it,
//! in brackets after the workspace that holds each one.
//!
//! A ranma tells the one around it what it has in a *report*, a private OSC
//! written to its terminal (`report_osc`), which the outer ranma reads off its
//! pane's output (see `osc`). A report carries a protocol version; one the
//! outer does not know, or none at all, leaves that workspace as it always
//! was. Pure: reports in, bar pieces out.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use unicode_width::UnicodeWidthStr;

use crate::bar::{Click, Piece, Segment, Style};
use crate::layout::PaneId;
use crate::theme::RoleDef;

/// The protocol this build speaks. A report or an answer from `OLDEST` up
/// to here is understood; anything else is ignored, and its holder is drawn
/// as if no report had come.
pub const PROTOCOL: u32 = 5;
/// The oldest protocol still understood.
pub const OLDEST: u32 = 1;
/// From this version an outer ranma labels the border of a pane whose ranma
/// it is not showing in its bar (the compact label below), so the ranma
/// inside draws no bar of its own even then. Version 1 did not.
pub const EDGE_SINCE: u32 = 2;
/// From this version an outer ranma takes `open_here_osc`: it fetches a file
/// from the pane's machine and opens it on its own. Before it, the request
/// would be ignored, so an inner one says so instead of sending it.
pub const OPEN_HERE_SINCE: u32 = 3;
/// From this version an outer ranma takes `download_here_osc`: it fetches a
/// file from the pane's machine into its Downloads folder and opens that.
pub const DOWNLOAD_HERE_SINCE: u32 = 4;
/// From this version an outer ranma takes `toasts_osc` and shows an inner
/// one's toasts in its own stack, so an inner one sends them up instead of
/// drawing them over the outer's (DESIGN.md, "Toasts from a nested ranma go
/// in the outer's stack").
pub const TOASTS_SINCE: u32 = 5;

/// Whether this build understands a peer speaking version `v`.
pub fn speaks(v: u32) -> bool {
    (OLDEST..=PROTOCOL).contains(&v)
}
/// The private OSC number: `ESC ] 51377 ; ... BEL`.
pub const OSC: &str = "51377";
/// A centre (the title) that would be cut below this many cells is left out.
pub const TITLE_FLOOR: usize = 12;

/// A ranma's bar as it travels to the ranma around it (card c464): its
/// sides, as `ranma.bar` declared them, what each module was told about
/// fitting and standing (`priority`, the widths, `style`), and the look,
/// its theme's `[bar]` and `[roles]` as the merged theme spells them. The
/// look is read by the outer's own strict parser: keys it does not know (a
/// newer inner) leave it drawing in its own look.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireBar {
    #[serde(default)]
    pub left: Vec<WireEntry>,
    #[serde(default)]
    pub center: Vec<WireEntry>,
    #[serde(default)]
    pub right: Vec<WireEntry>,
    #[serde(default)]
    pub center_min: u16,
    #[serde(default)]
    pub fits: BTreeMap<String, WireFit>,
    #[serde(default)]
    pub styles: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<serde_json::Value>,
    /// The modules of its bar it marks `nested = "own"` (card c472): the
    /// desk's value is shown for them, the inner's for the rest, so the
    /// host decides as it does for the rest of its bar. `None` from an older
    /// inner: the outer's own marks decide, as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<Vec<String>>,
    /// The text of its `separator` module (card c499). `None` from an
    /// older inner, which has no such module: the outer's own text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub separator: Option<String>,
}

/// A module's name, or a group of them in one pill.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WireEntry {
    Name(String),
    Group {
        pieces: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority: Option<u8>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WireFit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<WireWidth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<WireWidth>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireWidth {
    Cells(u16),
    Percent(u8),
}

/// What a ranma says about itself to the ranma around it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub v: u32,
    #[serde(default)]
    pub session: String,
    /// How many sessions it has: with more than one, the name is shown.
    #[serde(default = "one")]
    pub sessions: usize,
    /// The workspace on its screen; 0 while its scratchpad is shown.
    #[serde(default)]
    pub current: u8,
    /// Its session's accent, if it has one.
    #[serde(default)]
    pub accent: Option<[u8; 3]>,
    /// Its scratchpad has panes.
    #[serde(default)]
    pub scratch: bool,
    #[serde(default)]
    pub scratch_shown: bool,
    /// The key that shows its scratchpad, as a bind spells it.
    #[serde(default)]
    pub scratch_key: Option<String>,
    /// What the ranma in its scratchpad's focused pane reported, if one did:
    /// an `ssh` started there reaches a ranma like one in any workspace.
    /// An outer that does not know the field draws `S` as before.
    #[serde(default)]
    pub scratch_nest: Option<Box<Report>>,
    /// Its mode: `normal`, `wm`, `copy`, `search`, `link`. With no bar of its
    /// own, the outer's bar says it.
    #[serde(default)]
    pub mode: String,
    /// The label of the user mode it is in (`ranma.mode`), which `mode`
    /// reports as `wm`. An outer that does not know the field says ` WM `.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_label: Option<String>,
    /// A message it would have put in its bar.
    #[serde(default)]
    pub status: Option<String>,
    /// `status` is an error's, whose whole text is in its log: a click on
    /// it in the outer bar sends it the `logs` action (card c461). An older
    /// ranma sends none, and its message is not a way into anything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub status_error: bool,
    /// Its bar: what it shows and how it looks, for an outer ranma with
    /// `nested_bar = "inner"` to draw while the focus is here (card c464).
    /// An older ranma sends none, and the outer's own bar is drawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar: Option<WireBar>,
    /// Its outer leader: the key a click sends to reach past it.
    #[serde(default)]
    pub outer_leader: Option<String>,
    /// Its WM mode stays on after a bind: a click ends it with Esc.
    #[serde(default = "yes")]
    pub sticky: bool,
    #[serde(default)]
    pub ws: Vec<Ws>,
    /// The panes of the workspace on its screen, in the order its
    /// `pane_strip` draws them: with no bar of its own, the outer's strip
    /// shows them. An outer that does not know the field ignores it.
    #[serde(default)]
    pub panes: Vec<Chip>,
    /// Its bar modules' output, by name: with no bar of its own, the outer
    /// draws these in place of its own modules of the same name (DESIGN.md,
    /// "The bar's modules follow the nested path"). An outer that does not
    /// know the field ignores it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modules: BTreeMap<String, Vec<WirePiece>>,
    /// The modules among those it runs a click for: a click on one in the
    /// outer's bar is sent through to it (`click_paste`), so it acts where
    /// the value came from. An outer that does not know the field clicks its
    /// own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clicks: Vec<String>,
    /// The secret a forwarded click carries. It goes out only in this
    /// report, which only the ranma around it reads.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub click_token: String,
    /// The actions it runs for a toolbar button tapped in the outer
    /// (`action::FORWARDED`), sent like a click, with the same token
    /// (`action_paste`). An outer that does not know the field runs its
    /// buttons itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// The `[colors]` of the innermost ranma on its focus path, its own
    /// theme's when none further in sent any, spelt as `colors_osc` spells
    /// them: an outer with `theme_colors = "inner"` draws with these while
    /// this ranma's pane has focus. Only the report's top level carries them
    /// (a nested copy goes without), so a chain costs one set however deep.
    /// An outer that does not know the field ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<serde_json::Map<String, serde_json::Value>>,
}

const CLICK_WORD: &str = "ranma-click";

/// A fresh token (a click's, a terminal's mark): random enough that nothing in a pane guesses it.
pub fn new_click_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for i in 0..2u8 {
        // Each RandomState is seeded from the OS, differently every time.
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u8(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// What an outer ranma writes into the pane holding an inner one to click
/// `name` there: one bracketed paste, which the inner's client reads as a
/// single event and the inner takes before any modal or mode sees it, so
/// nothing is typed and nothing shows. Not keys: keys land in whatever has
/// the keyboard there.
pub fn click_paste(token: &str, name: &str) -> Vec<u8> {
    format!("\x1b[200~{CLICK_WORD} {token} {name}\x1b[201~").into_bytes()
}

/// The module a paste clicks, when it is an outer's click carrying this
/// ranma's token; `None` for any other paste, which is pasted as usual.
pub fn click_in_paste<'a>(text: &'a str, token: &str) -> Option<&'a str> {
    let mut words = text.split(' ');
    (words.next()? == CLICK_WORD && !token.is_empty() && words.next()? == token).then_some(())?;
    let name = words.next()?;
    (words.next().is_none() && !name.is_empty()).then_some(name)
}

const ACTION_WORD: &str = "ranma-action";

/// What an outer ranma writes into the pane holding an inner one to run a
/// toolbar button's `action` there: a paste, as `click_paste` is.
pub fn action_paste(token: &str, action: &str) -> Vec<u8> {
    format!("\x1b[200~{ACTION_WORD} {token} {action}\x1b[201~").into_bytes()
}

/// The action a paste runs, when it is an outer's toolbar tap carrying this
/// ranma's token; `None` for any other paste. The action is still only text:
/// the caller parses it and runs it only if it is one it forwards.
pub fn action_in_paste<'a>(text: &'a str, token: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(ACTION_WORD)?.strip_prefix(' ')?;
    let (t, action) = rest.split_once(' ')?;
    (!token.is_empty() && t == token && !action.is_empty() && !action.contains('\n'))
        .then_some(action)
}

/// A piece of a module's output on the wire: its text, and its style by
/// name (`normal`, `dim`, `accent`, `urgent`, or one of the theme's roles).
/// The name is resolved against the outer's theme, so a role the outer does
/// not declare is drawn plain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WirePiece {
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub style: String,
}

/// A module's segment as it goes out: each piece's style by name, a role
/// looked up by its definition (two roles defined alike are the same style
/// here, whichever name goes). Styles a module cannot produce go as plain.
pub fn to_wire(seg: &[Piece], roles: &BTreeMap<String, RoleDef>) -> Vec<WirePiece> {
    seg.iter()
        .map(|p| WirePiece {
            text: p.text.clone(),
            style: match p.style {
                Style::Dim => "dim".into(),
                Style::Accent => "accent".into(),
                Style::Urgent => "urgent".into(),
                Style::Role(def) => roles
                    .iter()
                    .find(|(_, d)| **d == def)
                    .map(|(n, _)| n.clone())
                    .unwrap_or_default(),
                _ => String::new(),
            },
        })
        .collect()
}

/// A module's segment as it came in, in this theme's styles. Lenient, as
/// the colours are: the two ends are different builds with different
/// themes, so a style this theme does not have is drawn plain rather than
/// as an error.
pub fn from_wire(w: &[WirePiece], roles: &BTreeMap<String, RoleDef>) -> Segment {
    w.iter()
        .map(|p| {
            let style = Style::from_name(&p.style, roles).unwrap_or(Style::Normal);
            Piece::new(p.text.clone(), style)
        })
        .collect()
}

/// A pane as a `pane_strip` chip names it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chip {
    pub label: String,
    #[serde(default)]
    pub focused: bool,
}

fn one() -> usize {
    1
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ws {
    pub n: u8,
    /// Its name, given or the program in its focused pane.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub occ: bool,
    #[serde(default)]
    pub urgent: bool,
    /// It printed while not shown (`monitor_activity`). Older builds send
    /// none and read past it.
    #[serde(default)]
    pub activity: bool,
    /// The key that goes to it, as a bind spells it (`3`).
    #[serde(default)]
    pub key: Option<String>,
    /// What the ranma in its focused pane reported, if one did.
    #[serde(default)]
    pub nest: Option<Box<Report>>,
}

impl Report {
    /// Parse a report's JSON; `None` for anything this build does not speak.
    /// What the outer's bar says for its mode, or `None` in normal mode.
    pub fn mode_chip(&self) -> Option<String> {
        if self.mode.is_empty() || self.mode == "normal" {
            return None;
        }
        Some(
            self.mode_label
                .clone()
                .unwrap_or_else(|| self.mode.to_uppercase()),
        )
    }

    pub fn parse(json: &str) -> Option<Report> {
        let r: Report = serde_json::from_str(json).ok()?;
        speaks(r.v).then_some(r)
    }

    fn any_urgent(&self) -> bool {
        self.ws
            .iter()
            .any(|w| w.urgent || w.nest.as_ref().is_some_and(|n| n.any_urgent()))
            || self.scratch_nest.as_ref().is_some_and(|n| n.any_urgent())
    }

    /// The report of the ranma in workspace `n`'s focused pane (0 is the
    /// scratchpad), if it reported.
    pub fn nest_of(&self, n: u8) -> Option<&Report> {
        if n == 0 {
            return self.scratch_nest.as_deref();
        }
        self.ws
            .iter()
            .find(|w| w.n == n)
            .and_then(|w| w.nest.as_deref())
    }

    /// The report of the ranma on the path: the one in this ranma's current
    /// workspace's focused pane (or its shown scratchpad's), if it reported.
    pub fn on_path(&self) -> Option<&Report> {
        self.nest_of(self.current)
    }
}

/// The panes `pane_strip` shows for a nested `path` (outermost first): the
/// innermost ranma's with two panes or more, if one has them.
pub fn strip_of<'a>(path: &[&'a Report]) -> Option<&'a [Chip]> {
    path.iter()
        .rev()
        .find(|r| r.panes.len() >= 2)
        .map(|r| r.panes.as_slice())
}

/// The report as it goes out: `ESC ] 51377 ; report ; <json> BEL`.
pub fn report_osc(r: &Report) -> Vec<u8> {
    let json = serde_json::to_string(r).unwrap_or_default();
    format!("\x1b]{OSC};report;{json}\x07").into_bytes()
}

/// A toast as it goes to the ranma around this one. `id` is this ranma's:
/// the outer keeps its own toast per id, remakes it when anything here
/// changes, and lets it go when the id is no longer sent. `ms` is how long
/// it was given, timed again on the outer's clock (and held by the pointer
/// there).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireToast {
    pub id: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<WirePiece>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub urgent: bool,
    pub ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<crate::toast::Progress>,
}

/// Every toast this ranma has up, oldest first, as it goes out:
/// `ESC ] 51377 ; toasts ; <json> BEL`. Sent whenever the list changes,
/// the whole list, so a lost one is made good by the next.
pub fn toasts_osc(list: &[WireToast]) -> Vec<u8> {
    let json = serde_json::to_string(list).unwrap_or_default();
    format!("\x1b]{OSC};toasts;{json}\x07").into_bytes()
}

/// The toasts a `toasts_osc` carries, if it is well formed.
pub fn toasts_in(json: &str) -> Option<Vec<WireToast>> {
    serde_json::from_str(json).ok()
}

/// A mark as the log writes it: enough to find the same terminal in the log
/// of the machine at the other end. Only what a mark is made of, since one
/// read out of a pane can be anything.
pub fn short_mark(mark: &str) -> String {
    mark.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect()
}

pub fn short_marks(marks: &[String]) -> String {
    if marks.is_empty() {
        return "none".into();
    }
    let short: Vec<String> = marks.iter().map(|m| short_mark(m)).collect();
    short.join(" ")
}

/// The most terminals' marks a list carries: far past any real nesting, and
/// a bound on what a pane can make this ranma keep.
pub const TERMINALS_MAX: usize = 64;

/// The marks of the terminals a ranma is shown on and shows, for the ranma
/// around it (DESIGN.md, "A server shown inside itself over ssh"). An outer
/// that does not know the word ignores it, so it takes no protocol number.
pub fn terminals_osc(marks: &[String]) -> Vec<u8> {
    let json = serde_json::to_string(marks).unwrap_or_default();
    format!("\x1b]{OSC};terminals;{json}\x07").into_bytes()
}

/// Those marks, read back; `None` when it is not a list of them.
pub fn terminals_in(json: &str) -> Option<Vec<String>> {
    let mut list: Vec<String> = serde_json::from_str(json).ok()?;
    list.truncate(TERMINALS_MAX);
    list.iter().all(|m| m.len() <= 64).then_some(list)
}

const TOAST_WORD: &str = "ranma-toast";

/// What an outer ranma writes into the pane holding an inner one when its
/// copy of the inner's toast `id` is clicked: a paste, as `click_paste` is,
/// so the inner runs what a click on it runs there.
pub fn toast_click_paste(token: &str, id: u64) -> Vec<u8> {
    format!("\x1b[200~{TOAST_WORD} {token} {id}\x1b[201~").into_bytes()
}

/// The toast a paste clicks, when it is an outer's click carrying this
/// ranma's token; `None` for any other paste.
pub fn toast_click_in_paste(text: &str, token: &str) -> Option<u64> {
    let mut words = text.split(' ');
    (words.next()? == TOAST_WORD && !token.is_empty() && words.next()? == token).then_some(())?;
    let id = words.next()?.parse().ok()?;
    words.next().is_none().then_some(id)
}

/// What a client asks its terminal at start: is a ranma drawing around me?
pub const HELLO: &str = "\x1b]51377;?\x07";

/// An inner ranma asks the one around it to run `paste_image` for it: the
/// clipboard is on the machine at the keyboard, which the outermost ranma is
/// on (DESIGN.md, "Pasting files into a pane that runs ssh").
pub const PASTE_IMAGE: &str = "\x1b]51377;paste-image\x07";

/// An inner ranma asks the one around it to open a file of the inner's
/// machine on the outer's (DESIGN.md, "Opening a far file here"):
/// `open-here;<path in hex>`, hex so no byte of the path can end the OSC.
pub fn open_here_osc(path: &str) -> Vec<u8> {
    path_osc("open-here", path)
}

/// An inner ranma asks the one around it to download a file of the inner's
/// machine into the outer's Downloads folder and open that folder (DESIGN.md,
/// "Downloading a far file here"): `download-here;<path in hex>`.
pub fn download_here_osc(path: &str) -> Vec<u8> {
    path_osc("download-here", path)
}

fn path_osc(verb: &str, path: &str) -> Vec<u8> {
    let hex: String = path.bytes().map(|b| format!("{b:02x}")).collect();
    format!("\x1b]{OSC};{verb};{hex}\x07").into_bytes()
}

/// The path an `open_here_osc` or a `download_here_osc` carries, if it is
/// well formed.
pub fn open_here_path(hex: &str) -> Option<String> {
    if hex.is_empty() || !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

/// An outer ranma's answer to `HELLO`: `ranma;1;<newest>`. The first number
/// stays 1 for good, because a version-1 inner accepts exactly that and reads
/// no further; a newer one reads the last number as what the outer speaks.
pub fn hello_reply() -> Vec<u8> {
    format!("\x1b]{OSC};ranma;{OLDEST};{PROTOCOL}\x07").into_bytes()
}

/// An outer ranma's colours, sent just ahead of its answer to `HELLO`:
/// `colors;<json>`, every role of its theme as that theme spells it. A ranma
/// inside with `theme_colors = "outer"` draws with them (DESIGN.md, "An inner
/// ranma in the outer's colours"). Only at the hello, never later: after it,
/// the inner client's input goes through crossterm, which would read an
/// unasked OSC as keys. A client of any build strips OSCs from what it was
/// typed while starting, so an older inner ignores this.
pub fn colors_osc(c: &crate::theme::Colors) -> Vec<u8> {
    let json = serde_json::to_string(c).unwrap_or_default();
    format!("\x1b]{OSC};colors;{json}\x07").into_bytes()
}

/// The colours an outer ranma sent with its answer, if it sent any; read
/// leniently later (`Colors::overlay`), since that ranma may be a build with
/// roles this one does not know.
pub fn outer_colors_in(input: &[u8]) -> Option<serde_json::Map<String, serde_json::Value>> {
    let text = String::from_utf8_lossy(input);
    let marker = format!("\x1b]{OSC};colors;");
    let at = text.find(&marker)? + marker.len();
    let end = text[at..].find(['\x07', '\x1b'])?;
    match serde_json::from_str(&text[at..at + end]).ok()? {
        serde_json::Value::Object(m) => Some(m),
        _ => None,
    }
}

/// The protocol an outer ranma answered `HELLO` with, found in what the
/// terminal sent back; `None` when no ranma answered (a plain terminal).
pub fn outer_in(input: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(input);
    let marker = format!("\x1b]{OSC};ranma;");
    let at = text.find(&marker)? + marker.len();
    let mut rest = text[at..].chars().peekable();
    loop {
        let v: String = std::iter::from_fn(|| rest.next_if(char::is_ascii_digit)).collect();
        let v: u32 = v.parse().ok()?;
        if rest.next_if_eq(&';').is_none() {
            return Some(v);
        }
    }
}

// ---- drawing -------------------------------------------------------------------

/// How much a set of workspaces gives way, step by step (see `STEPS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Opts {
    /// Expand every workspace holding a reporting ranma, not only the one on
    /// the path (the `nested = "all"` setting).
    pub expand_all: bool,
    /// Collapse the expanded workspaces that are not on the path.
    pub collapse: bool,
    /// Levels at or below this lose their names (off the path).
    pub drop_from: Option<usize>,
    /// Names on the path go too.
    pub drop_cur: bool,
}

/// The ladder the left side steps down until it fits beside the right side,
/// each step on top of the ones before, one whole level at a time.
const STEPS: [(Opts, bool); 6] = [
    (
        Opts {
            expand_all: false,
            collapse: false,
            drop_from: None,
            drop_cur: false,
        },
        false,
    ),
    // Only when expanding all: the others collapse to their holder.
    (
        Opts {
            expand_all: false,
            collapse: true,
            drop_from: None,
            drop_cur: false,
        },
        true,
    ),
    (
        Opts {
            expand_all: false,
            collapse: false,
            drop_from: Some(2),
            drop_cur: false,
        },
        false,
    ),
    (
        Opts {
            expand_all: false,
            collapse: false,
            drop_from: Some(1),
            drop_cur: false,
        },
        false,
    ),
    (
        Opts {
            expand_all: false,
            collapse: false,
            drop_from: Some(0),
            drop_cur: false,
        },
        false,
    ),
    (
        Opts {
            expand_all: false,
            collapse: false,
            drop_from: Some(0),
            drop_cur: true,
        },
        false,
    ),
];

/// The options at each step of the ladder, accumulated.
pub fn ladder(expand_all: bool) -> Vec<Opts> {
    let mut o = Opts {
        expand_all,
        ..Opts::default()
    };
    let mut out = Vec::new();
    for (step, all_only) in STEPS {
        if all_only && !expand_all {
            continue;
        }
        o.collapse |= step.collapse;
        if step.drop_from.is_some() {
            o.drop_from = step.drop_from;
        }
        o.drop_cur |= step.drop_cur;
        out.push(o);
    }
    out
}

/// A set of workspaces as bar pieces: the outer's at level 0 (padded, as the
/// workspaces module always drew them), inner ones unpadded inside brackets.
/// `path` is where these workspaces sit, for clicks: the outer holder's
/// number, then each level's workspace down to here.
pub fn pieces(set: &Report, level: usize, on_path: bool, o: &Opts, path: &[u8]) -> Segment {
    pieces_in(set, level, on_path, o, path, None)
}

/// [`pieces`], each workspace drawn with the theme's formats when `fmt` is
/// given (`nested_format = "theme"`), which carry their own spacing.
pub fn pieces_in(
    set: &Report,
    level: usize,
    on_path: bool,
    o: &Opts,
    path: &[u8],
    fmt: Option<&WsFormats>,
) -> Segment {
    let pad = level == 0 && fmt.is_none();
    let mut out: Segment = Vec::new();
    let click = |n: u8| -> Option<Click> {
        let mut p = path.to_vec();
        p.push(n);
        click_for(&p)
    };
    // Inside brackets, items with names are a space apart; in the theme's
    // formats they are drawn as written (their own spacing is the look),
    // with a space only where two would touch.
    let inside = level > 0;
    let gap = |out: &mut Segment, next: &str| {
        let touching = out
            .last()
            .is_some_and(|p: &Piece| !p.text.ends_with(char::is_whitespace))
            && !next.starts_with(char::is_whitespace);
        if inside && (fmt.is_none() || touching) && !out.is_empty() {
            out.push(Piece::new(" ", Style::Normal));
        }
    };
    for w in set.ws.iter() {
        let cur = w.n == set.current;
        let here = on_path && cur;
        let nest = w.nest.as_deref();
        let expand = nest.is_some() && (here || (o.expand_all && !o.collapse));
        let keep_name = if here {
            !o.drop_cur
        } else {
            o.drop_from.is_none_or(|d| level < d)
        };
        if let (true, Some(n)) = (expand, nest) {
            let at = Holder {
                label: &w.n.to_string(),
                n: w.n,
                cur,
                here,
            };
            gap(&mut out, "x");
            expanded(&mut out, &at, n, level, o, path, fmt);
            continue;
        }
        let urgent_here = w.urgent || nest.is_some_and(Report::any_urgent);
        let label = match (fmt, &w.name, keep_name) {
            (Some(f), name, keep) => f.render(
                &w.n.to_string(),
                name.as_deref().filter(|_| keep),
                cur,
                urgent_here,
                w.activity,
                w.occ,
            ),
            (None, Some(name), true) => format!("{}:{name}", w.n),
            _ => w.n.to_string(),
        };
        gap(&mut out, &label);
        // The count goes with the name when the ladder drops names.
        let inside = nest
            .filter(|_| keep_name && w.name.is_some())
            .and_then(in_use);
        let style = if cur && level == 0 {
            Style::WsActive
        } else if here {
            Style::WsInner(set.accent)
        } else if cur {
            Style::WsHolder
        } else if w.urgent || nest.is_some_and(Report::any_urgent) {
            Style::WsUrgent
        } else if w.activity {
            Style::WsActivity
        } else if w.occ {
            Style::WsOccupied
        } else {
            Style::WsEmpty
        };
        match inside {
            Some(k) => {
                let hold = click(w.n);
                out.push(with(
                    Piece::new(if pad { format!(" {label}") } else { label }, style),
                    hold,
                ));
                let count = format!("[{k}]");
                out.push(with(
                    Piece::new(if pad { format!("{count} ") } else { count }, Style::Dim),
                    hold,
                ));
            }
            None => {
                let text = if pad { format!(" {label} ") } else { label };
                out.push(with(Piece::new(text, style), click(w.n)));
            }
        }
    }
    if set.scratch {
        gap(&mut out, "S");
        // An ssh started in the scratchpad reaches a ranma like any pane: `S`
        // holds it as a workspace would.
        let here = on_path && set.scratch_shown;
        let nest = set.scratch_nest.as_deref();
        match nest {
            Some(n) if here || (o.expand_all && !o.collapse) => {
                let at = Holder {
                    label: "S",
                    n: 0,
                    cur: set.scratch_shown,
                    here,
                };
                expanded(&mut out, &at, n, level, o, path, fmt);
            }
            _ => {
                // Shown, the scratchpad is where that ranma is (its `current`
                // is 0), so it takes the colour its current workspace would.
                let style = match (set.scratch_shown, pad, on_path) {
                    (false, _, _) if nest.is_some_and(Report::any_urgent) => Style::WsUrgent,
                    (false, _, _) => Style::WsOccupied,
                    (true, true, _) => Style::WsActive,
                    (true, false, true) => Style::WsInner(set.accent),
                    (true, false, false) => Style::WsHolder,
                };
                // `S` is its own name: the count goes when names at this
                // level do, as a workspace's goes with its name.
                let keep = o.drop_from.is_none_or(|d| level < d);
                match nest.filter(|_| keep).and_then(in_use) {
                    Some(k) => {
                        out.push(with(
                            Piece::new(if pad { " S" } else { "S" }, style),
                            click(0),
                        ));
                        let count = format!("[{k}]");
                        out.push(with(
                            Piece::new(if pad { format!("{count} ") } else { count }, Style::Dim),
                            click(0),
                        ));
                    }
                    None => {
                        let text = if pad { " S " } else { "S" };
                        out.push(with(Piece::new(text, style), click(0)));
                    }
                }
            }
        }
    }
    out
}

/// The theme's workspace formats, for `nested_format = "theme"`: every
/// level of the expanded bar drawn as the workspaces module draws this
/// ranma's own (dots, icons), not as `n:name` (card c465).
pub struct WsFormats<'a> {
    pub current: &'a crate::theme::Format,
    pub plain: &'a crate::theme::Format,
    pub urgent: Option<&'a crate::theme::Format>,
    pub activity: Option<&'a crate::theme::Format>,
    pub empty: Option<&'a crate::theme::Format>,
}

impl<'a> WsFormats<'a> {
    pub fn of(bar: &'a crate::theme::Bar) -> WsFormats<'a> {
        WsFormats {
            current: &bar.workspace_current_format,
            plain: &bar.workspace_format,
            urgent: bar.workspace_urgent_format.as_ref(),
            activity: bar.workspace_activity_format.as_ref(),
            empty: bar.workspace_empty_format.as_ref(),
        }
    }

    /// A workspace by its state, as the workspaces module picks: current,
    /// urgent, activity, then empty or occupied.
    fn render(
        &self,
        n: &str,
        name: Option<&str>,
        cur: bool,
        urgent: bool,
        activity: bool,
        occ: bool,
    ) -> String {
        let f = if cur {
            self.current
        } else if let (true, Some(f)) = (urgent, self.urgent) {
            f
        } else if let (true, Some(f)) = (activity, self.activity) {
            f
        } else if let (false, Some(f)) = (occ, self.empty) {
            f
        } else {
            self.plain
        };
        f.render(|v| match v {
            "n" => Some(n.to_string()),
            "name" => name.map(str::to_string),
            _ => None,
        })
    }
}

/// A workspace (or `S`) whose ranma's workspaces are drawn after it.
struct Holder<'a> {
    label: &'a str,
    /// Its number, 0 for the scratchpad: where a click on it goes.
    n: u8,
    /// The current one of its set.
    cur: bool,
    /// On the path: current, in a set that is.
    here: bool,
}

/// A holder expanded: its label, then the workspaces of the ranma inside it
/// (`n`) in brackets.
fn expanded(
    out: &mut Segment,
    at: &Holder,
    n: &Report,
    level: usize,
    o: &Opts,
    path: &[u8],
    fmt: Option<&WsFormats>,
) {
    let pad = level == 0 && fmt.is_none();
    let mut p = path.to_vec();
    p.push(at.n);
    let hold = click_for(&p);
    let sess = if n.sessions > 1 {
        format!(":{}", n.session)
    } else {
        String::new()
    };
    let label = at.label;
    if let Some(f) = fmt {
        // The holder in its state's format; the session follows it.
        let style = if level == 0 && at.cur {
            Style::WsActive
        } else if at.here {
            Style::WsHolder
        } else {
            Style::WsOccupied
        };
        // As written, as the workspaces module draws a chip.
        let text = f.render(label, None, at.cur, false, false, true);
        out.push(with(Piece::new(format!("{text}{sess}"), style), hold));
    } else if pad {
        let style = if at.cur {
            Style::WsActive
        } else {
            Style::WsOccupied
        };
        out.push(with(Piece::new(format!(" {label}{sess} "), style), hold));
    } else {
        let style = if at.here {
            Style::WsHolder
        } else {
            Style::WsOccupied
        };
        out.push(with(Piece::new(format!("{label}{sess}"), style), hold));
        out.push(Piece::new(" ", Style::Normal));
    }
    out.push(with(Piece::new("[", Style::Dim), hold));
    out.extend(pieces_in(n, level + 1, at.here, o, &p, fmt));
    out.push(with(Piece::new("]", Style::Dim), hold));
    if pad || (fmt.is_some() && level == 0) {
        out.push(Piece::new(" ", Style::Normal));
    }
}

fn with(p: Piece, c: Option<Click>) -> Piece {
    match c {
        Some(c) => p.on_click(c),
        None => p,
    }
}

/// A click on a workspace at the end of `path`: the outer's own (`[n]`), or
/// one inside a holder, up to four levels down.
fn click_for(path: &[u8]) -> Option<Click> {
    match path {
        [] => None,
        [n] => Some(Click::Workspace(*n)),
        [holder, rest @ ..] if rest.len() <= 4 => {
            let mut p = [0u8; 4];
            p[..rest.len()].copy_from_slice(rest);
            Some(Click::Nested {
                holder: *holder,
                depth: rest.len() as u8,
                path: p,
            })
        }
        _ => None,
    }
}

/// A workspace of a ranma inside this one, as a line of a tree under its
/// holder: what brackets are on a bar that is a row (card c525).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    /// 1 for the workspaces of the ranma in a workspace here.
    pub depth: usize,
    /// For each level above, whether its line goes on below this one.
    pub trunk: Vec<bool>,
    /// The last of its set.
    pub last: bool,
    pub label: String,
    pub name: Option<String>,
    pub style: Style,
    pub mark: char,
    pub click: Option<Click>,
    /// It holds a ranma whose workspaces are not drawn: how many.
    pub count: Option<usize>,
}

/// The workspaces of `r`, the ranma held at `path`, and of the ranmas on the
/// path inside it, `deepest` levels down. `all` expands those off the path.
pub fn tree(r: &Report, path: &[u8], on_path: bool, all: bool, deepest: usize) -> Vec<TreeRow> {
    let mut out = Vec::new();
    grow(&mut out, r, path, on_path, all, deepest, &[]);
    out
}

fn grow(
    out: &mut Vec<TreeRow>,
    r: &Report,
    path: &[u8],
    on_path: bool,
    all: bool,
    deepest: usize,
    trunk: &[bool],
) {
    let depth = trunk.len() + 1;
    let rows = r.ws.len() + usize::from(r.scratch);
    for i in 0..rows {
        // The scratchpad after the workspaces, as everywhere.
        let w = r.ws.get(i);
        let n = w.map_or(0, |w| w.n);
        let cur = w.map_or(r.scratch_shown, |w| w.n == r.current);
        let nest = match w {
            Some(w) => w.nest.as_deref(),
            None => r.scratch_nest.as_deref(),
        };
        let here = on_path && cur;
        let open = nest.filter(|_| depth < deepest && (here || all));
        let urgent =
            w.is_some_and(|w| w.urgent) || nest.is_some_and(|n| open.is_none() && n.any_urgent());
        let activity = w.is_some_and(|w| w.activity);
        let style = match () {
            _ if here && open.is_none() => Style::WsInner(r.accent),
            _ if cur => Style::WsHolder,
            _ if urgent => Style::WsUrgent,
            _ if activity => Style::WsActivity,
            _ if w.is_none_or(|w| w.occ) => Style::WsOccupied,
            _ => Style::WsEmpty,
        };
        let mut at = path.to_vec();
        at.push(n);
        let last = i + 1 == rows;
        out.push(TreeRow {
            depth,
            trunk: trunk.to_vec(),
            last,
            label: w.map_or("S".into(), |w| w.n.to_string()),
            name: w.and_then(|w| w.name.clone()),
            style,
            mark: match () {
                _ if urgent && !cur => '!',
                _ if activity && !cur => '•',
                _ => ' ',
            },
            click: click_for(&at),
            count: nest.filter(|_| open.is_none()).and_then(in_use),
        });
        if let Some(n) = open {
            let mut below = trunk.to_vec();
            below.push(!last);
            grow(out, n, &at, here, all, deepest, &below);
        }
    }
}

/// How many workspaces a ranma has in use, for a collapsed holder to say:
/// `1:vps[2]` reads as "two in there" without expanding it. Only workspaces
/// in use: its current empty one, or a `show = "all"` list, would inflate it.
/// `None` when there are none, so an idle ranma adds nothing.
pub fn in_use(r: &Report) -> Option<usize> {
    Some(r.ws.iter().filter(|w| w.occ).count()).filter(|k| *k > 0)
}

/// Whether any workspace would expand at the first step: only then does the
/// bar use the ladder, so a bar with nothing nested is exactly as it was.
pub fn expands(set: &Report, expand_all: bool) -> bool {
    set.ws
        .iter()
        .any(|w| w.nest.is_some() && (expand_all || w.n == set.current))
        || (set.scratch_nest.is_some() && (expand_all || set.scratch_shown))
}

/// The bar with nested workspaces: the three sides as `sides` builds them
/// round the workspaces of `set` (on whichever side the bar puts them,
/// with that side's pills and arrows), stepped down the ladder until the
/// sides fit, a cell between those that show (the centre counted only when
/// it holds them: otherwise it gives way, as it always did); then laid out as
/// any bar is (`bar::fit_keep`): the centre keeps `keep` cells, and is left
/// out when that would cut it below `floor` (`TITLE_FLOOR` for the title).
/// With nothing to expand this is today's bar, exactly.
#[allow(clippy::too_many_arguments)]
pub fn fit_nested(
    sides: &dyn Fn(Segment) -> [Vec<Segment>; 3],
    set: &Report,
    sep: &str,
    cols: u16,
    expand_all: bool,
    floor: usize,
    keep: usize,
    fmt: Option<&WsFormats>,
    ws_center: bool,
) -> Vec<(u16, Piece)> {
    // The nested workspaces are one module: one pill, one pair of caps.
    let build = |o: &Opts| sides(pieces_in(set, 0, true, o, &[], fmt));
    // The sides the workspaces must fit beside. The centre gives way to
    // them (a long title is cut, not the names), unless they are in it.
    let fits = |b: &[Vec<Segment>; 3]| {
        let ws: Vec<usize> = b
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 1 || ws_center)
            .map(|(_, s)| crate::bar::joined_width(s, sep))
            .collect();
        let shown = ws.iter().filter(|w| **w > 0).count();
        ws.iter().sum::<usize>() + shown.saturating_sub(1) <= cols as usize
    };
    let mut b = build(&Opts::default());
    if expands(set, expand_all) {
        for o in &ladder(expand_all) {
            b = build(o);
            if fits(&b) {
                break;
            }
        }
    }
    let [left, center, right] = b;
    crate::bar::fit_keep(&left, &center, &right, sep, cols, floor, keep)
}

// ---- the compact label -------------------------------------------------------------
//
// A pane whose ranma reports but is not on the focus path: the outer bar does
// not show its workspaces, so the outer writes a label on the pane's border
// instead (design: `doc/briefs/done/UNFOCUSED_BAR.md`, cell for cell in
// `doc/handoffs/done/UNFOCUSED_BAR_MOCK.txt`):
//
//     ╰──────────── pc [1:zsh 2:nvim 3:logs S] ─╯

/// The last step of the label's ladder: the host cut with `…`. Each step
/// adds to the ones before:
///
/// 0. everything: host, session, workspaces in use with names, `S`
/// 1. names go, except the current one (a `[k]` count goes with its name)
/// 2. the session name goes
/// 3. workspaces neither current nor urgent go, and `S`
/// 4. the current name goes: number only
/// 5. the brackets go: the host alone, urgent when anything inside is
/// 6. the host is cut with `…`
pub const LABEL_LAST_STEP: usize = 6;

fn urgent_ws(w: &Ws) -> bool {
    w.urgent || w.nest.as_ref().is_some_and(|n| n.any_urgent())
}

/// The label at one step of its ladder (0 to 5). Clicks: a workspace goes
/// there inside `pane`, anything else focuses `pane`.
pub fn label(r: &Report, host: &str, step: usize, pane: PaneId) -> Segment {
    let k = step;
    let focus = Click::Pane(pane);
    let go = |n: u8| Click::InPane { pane, n };
    let mut out: Segment = Vec::new();
    if let Some(m) = r.mode_chip() {
        out.push(Piece::new(format!(" {m} "), Style::Mode).on_click(focus));
        out.push(Piece::new(" ", Style::Normal));
    }
    let any_urgent = r.any_urgent();
    let host_style = if k >= 5 && any_urgent {
        Style::WsUrgent
    } else {
        Style::Normal
    };
    out.push(Piece::new(host, host_style).on_click(focus));
    if r.sessions > 1 && k < 2 {
        out.push(Piece::new(format!(":{}", r.session), Style::Dim).on_click(focus));
    }
    if k >= 5 {
        return out;
    }
    let mut items: Vec<Segment> = Vec::new();
    for w in &r.ws {
        let cur = w.n == r.current;
        let urg = urgent_ws(w);
        // Nothing to see from another pane in an empty workspace.
        if !cur && !w.occ && !urg {
            continue;
        }
        if k >= 3 && !cur && !urg {
            continue;
        }
        let keep = if cur { k < 4 } else { k < 1 };
        let text = match (&w.name, keep) {
            (Some(name), true) => format!("{}:{name}", w.n),
            _ => w.n.to_string(),
        };
        let style = if urg {
            Style::WsUrgent
        } else if cur {
            Style::WsHolder
        } else {
            Style::Dim
        };
        let mut it = vec![Piece::new(text, style).on_click(go(w.n))];
        if keep
            && w.name.is_some()
            && let Some(c) = w.nest.as_deref().and_then(in_use)
        {
            it.push(Piece::new(format!("[{c}]"), Style::Dim).on_click(go(w.n)));
        }
        items.push(it);
    }
    // Shown, the scratchpad is where that ranma is: it stays as the current
    // workspace would.
    let scratch_urgent = r.scratch_nest.as_ref().is_some_and(|n| n.any_urgent());
    if r.scratch && (k < 3 || ((r.scratch_shown || scratch_urgent) && k < 5)) {
        let style = if scratch_urgent {
            Style::WsUrgent
        } else if r.scratch_shown {
            Style::WsHolder
        } else {
            Style::Dim
        };
        let mut it = vec![Piece::new("S", style).on_click(go(0))];
        if k < 1
            && let Some(c) = r.scratch_nest.as_deref().and_then(in_use)
        {
            it.push(Piece::new(format!("[{c}]"), Style::Dim).on_click(go(0)));
        }
        items.push(it);
    }
    if items.is_empty() {
        return out;
    }
    out.push(Piece::new(" ", Style::Normal));
    out.push(Piece::new("[", Style::Dim).on_click(focus));
    for (i, it) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(Piece::new(" ", Style::Normal));
        }
        out.extend(it);
    }
    out.push(Piece::new("]", Style::Dim).on_click(focus));
    out
}

fn seg_width(s: &[Piece]) -> usize {
    s.iter().map(|p| p.text.width()).sum()
}

/// Cut pieces to `max` cells, the last one kept ending in `…`.
fn cut(seg: Segment, max: usize) -> Segment {
    if seg_width(&seg) <= max {
        return seg;
    }
    let mut out = Vec::new();
    let mut used = 0;
    for p in seg {
        let w = p.text.width();
        if used + w < max {
            used += w;
            out.push(p);
            continue;
        }
        let mut t = String::new();
        for c in p.text.chars() {
            let cw = c.to_string().width();
            if used + cw + 1 > max {
                break;
            }
            used += cw;
            t.push(c);
        }
        t.push('…');
        out.push(Piece { text: t, ..p });
        break;
    }
    out
}

/// The first step of the ladder whose label fits in `avail` cells, and that
/// label; the last step cuts the host.
pub fn compact(r: &Report, host: &str, avail: usize, pane: PaneId) -> (usize, Segment) {
    for k in 0..LABEL_LAST_STEP {
        let l = label(r, host, k, pane);
        if seg_width(&l) <= avail {
            return (k, l);
        }
    }
    let l = label(r, host, LABEL_LAST_STEP - 1, pane);
    if avail == 0 {
        return (LABEL_LAST_STEP, Vec::new());
    }
    (LABEL_LAST_STEP, cut(l, avail))
}

/// The label on a border edge `w` cells wide: the column (from the edge's
/// left end) of the space before it, the step it took, and the label.
/// ` label ` ends three cells from the right, leaving `─╯`; at least `╰─`
/// stays on the left. `None` when the edge has no room for a cell of it.
pub fn on_edge(r: &Report, host: &str, w: u16, pane: PaneId) -> Option<(u16, usize, Segment)> {
    let avail = (w as usize).checked_sub(6).filter(|a| *a >= 1)?;
    let (k, l) = compact(r, host, avail, pane);
    let lw = seg_width(&l) as u16;
    Some((w - 4 - lw, k, l))
}

/// The fallback with no border: the label over the right end of a row `w`
/// cells wide, one blank cell either side; the column of the blank before it.
pub fn in_row(r: &Report, host: &str, w: u16, pane: PaneId) -> Option<(u16, usize, Segment)> {
    let avail = (w as usize).checked_sub(2).filter(|a| *a >= 1)?;
    let (k, l) = compact(r, host, avail, pane);
    let lw = seg_width(&l) as u16;
    Some((w - 2 - lw, k, l))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toasts_travel_whole_and_come_back_as_they_went() {
        let list = vec![
            WireToast {
                id: 3,
                text: "uploading to vps".into(),
                source: None,
                icon: Some(WirePiece {
                    text: "✓".into(),
                    style: "accent".into(),
                }),
                detail: Some("Esc cancels".into()),
                urgent: false,
                ms: 5000,
                progress: Some(crate::toast::Progress {
                    done: 10,
                    total: Some(40),
                }),
            },
            WireToast {
                id: 4,
                text: "a \x07 bell".into(),
                source: Some("me@vps:~".into()),
                icon: None,
                detail: None,
                urgent: true,
                ms: 1,
                progress: None,
            },
        ];
        let osc = String::from_utf8(toasts_osc(&list)).unwrap();
        let body = osc
            .strip_prefix("\x1b]51377;toasts;")
            .and_then(|b| b.strip_suffix('\x07'))
            .unwrap();
        assert!(
            !body.contains('\x07'),
            "a bell in a toast cannot end the OSC"
        );
        assert_eq!(toasts_in(body), Some(list));
        assert_eq!(toasts_in("[]"), Some(vec![]));
        assert_eq!(toasts_in("{"), None);
        // A newer inner's fields are read past.
        assert_eq!(
            toasts_in(r#"[{"id":1,"text":"x","ms":5,"later":true}]"#).map(|l| l.len()),
            Some(1)
        );
    }

    #[test]
    fn a_toast_click_needs_the_token() {
        let p = String::from_utf8(toast_click_paste("t0k", 12)).unwrap();
        let text = p
            .strip_prefix("\x1b[200~")
            .and_then(|t| t.strip_suffix("\x1b[201~"))
            .unwrap();
        assert_eq!(toast_click_in_paste(text, "t0k"), Some(12));
        assert_eq!(toast_click_in_paste(text, "other"), None);
        assert_eq!(toast_click_in_paste(text, ""), None);
        assert_eq!(toast_click_in_paste("ranma-toast t0k twelve", "t0k"), None);
        assert_eq!(toast_click_in_paste("ranma-toast t0k 1 2", "t0k"), None);
    }

    fn ws(n: u8, name: &str) -> Ws {
        Ws {
            n,
            name: Some(name.into()),
            occ: true,
            urgent: false,
            activity: false,
            key: Some(n.to_string()),
            nest: None,
        }
    }

    fn report(current: u8, ws: Vec<Ws>) -> Report {
        Report {
            v: PROTOCOL,
            session: String::new(),
            sessions: 1,
            current,
            accent: None,
            scratch: false,
            scratch_shown: false,
            scratch_key: None,
            scratch_nest: None,
            mode: "normal".into(),
            mode_label: None,
            status: None,
            status_error: false,
            bar: None,
            outer_leader: Some("ctrl+alt+b".into()),
            sticky: true,
            ws,
            panes: Vec::new(),
            modules: BTreeMap::new(),
            clicks: Vec::new(),
            click_token: String::new(),
            actions: Vec::new(),
            colors: None,
        }
    }

    /// The design's scenario: outer `1:zsh 2:ssh 3:ai`, on 2; 2 holds a ranma
    /// on `3:ranma` (or on 5, holding a third one on `2:logs`); 3 holds one
    /// with `1:claude 2:zsh`.
    fn scenario(levels: usize, inner_current: u8) -> Report {
        let innermost = report(2, vec![ws(1, "htop"), ws(2, "logs")]);
        let mut five = ws(5, "zsh");
        if levels > 1 {
            five.nest = Some(Box::new(innermost));
        }
        let mut inner = report(
            inner_current,
            vec![
                ws(1, "kumiko"),
                ws(2, "notebooks"),
                ws(3, "ranma"),
                ws(4, "ranobe"),
                five,
            ],
        );
        inner.scratch = true;
        let ai = report(1, vec![ws(1, "claude"), ws(2, "zsh")]);
        let mut two = ws(2, "ssh");
        two.nest = Some(Box::new(inner));
        let mut three = ws(3, "ai");
        three.nest = Some(Box::new(ai));
        report(2, vec![ws(1, "zsh"), two, three])
    }

    /// A shown scratchpad is where its ranma is, so its `S` takes the colour
    /// that ranma's current workspace would: the inner accent on the path,
    /// the holder's colour off it, and plain occupied when it is hidden.
    /// The brackets of a row, as lines: the path open, what is off it
    /// counted, and a rail's one level.
    #[test]
    fn a_tree_is_the_brackets_on_lines() {
        let mut deep = ws(2, "pc");
        deep.nest = Some(Box::new(report(1, vec![ws(1, "zsh"), ws(2, "top")])));
        let mut far = ws(3, "box");
        far.nest = Some(Box::new(report(1, vec![ws(1, "zsh")])));
        far.urgent = true;
        let mut r = report(2, vec![ws(1, "nvim"), deep, far]);
        r.scratch = true;
        let draw = |rows: &[TreeRow]| -> Vec<String> {
            rows.iter()
                .map(|t| {
                    format!(
                        "{}{}{}{}{}",
                        t.mark,
                        " |".repeat(t.trunk.len()),
                        if t.last { "`" } else { "+" },
                        t.label,
                        t.count.map_or(String::new(), |k| format!("[{k}]"))
                    )
                })
                .collect()
        };
        let t = tree(&r, &[4], true, false, 9);
        assert_eq!(draw(&t), [" +1", " +2", "  |+1", "  |`2", "!+3[1]", " `S"]);
        assert_eq!(t[2].style, Style::WsInner(None));
        assert_eq!(t[1].style, Style::WsHolder);
        assert_eq!(
            t[3].click,
            Some(Click::Nested {
                holder: 4,
                depth: 2,
                path: [2, 2, 0, 0]
            })
        );
        let t = tree(&r, &[4], true, true, 9);
        assert_eq!(t.len(), 7, "all of them open");
        let t = tree(&r, &[4], true, true, 1);
        assert_eq!(draw(&t), [" +1", " +2[2]", "!+3[1]", " `S"]);
        assert_eq!(t[1].style, Style::WsInner(None), "the end of what shows");
    }

    #[test]
    fn a_shown_inner_scratchpad_looks_current() {
        let s_style = |set: &Report, on_path: bool| {
            pieces(set, 1, on_path, &Opts::default(), &[2])
                .into_iter()
                .find(|p| p.text == "S")
                .map(|p| p.style)
        };
        let mut inner = report(3, vec![ws(1, "kumiko"), ws(3, "ranma")]);
        inner.scratch = true;
        inner.accent = Some([1, 2, 3]);
        assert_eq!(s_style(&inner, true), Some(Style::WsOccupied));
        inner.scratch_shown = true;
        inner.current = 0;
        assert_eq!(s_style(&inner, true), Some(Style::WsInner(Some([1, 2, 3]))));
        assert_eq!(s_style(&inner, false), Some(Style::WsHolder));
        assert_eq!(
            pieces(&inner, 0, true, &Opts::default(), &[])
                .into_iter()
                .find(|p| p.text == " S ")
                .map(|p| p.style),
            Some(Style::WsActive),
            "the outer's own, as the workspaces module draws it"
        );
    }

    /// `nested_format = "theme"`: every level in the theme's workspace
    /// formats, by state, the current one's included (card c465).
    #[test]
    fn the_expanded_workspaces_take_the_themes_formats() {
        let f = |s: &str| crate::theme::Format::parse(s).unwrap();
        // As sekai spells them: their own spacing on both sides.
        let (cur, plain, empty) = (f(" ● "), f(" •[{name}] "), f(" · "));
        let fmt = WsFormats {
            current: &cur,
            plain: &plain,
            urgent: None,
            activity: None,
            empty: Some(&empty),
        };
        let mut inner = report(1, vec![]);
        inner.ws = vec![
            Ws {
                n: 1,
                name: None,
                occ: true,
                urgent: false,
                activity: false,
                key: None,
                nest: None,
            },
            Ws {
                n: 2,
                name: None,
                occ: true,
                urgent: false,
                activity: false,
                key: None,
                nest: None,
            },
            Ws {
                n: 3,
                name: None,
                occ: false,
                urgent: false,
                activity: false,
                key: None,
                nest: None,
            },
        ];
        let mut outer = report(1, vec![]);
        outer.ws = vec![Ws {
            n: 1,
            name: None,
            occ: true,
            urgent: false,
            activity: false,
            key: None,
            nest: Some(Box::new(inner)),
        }];
        let text: String = pieces_in(&outer, 0, true, &Opts::default(), &[], Some(&fmt))
            .iter()
            .map(|p| p.text.clone())
            .collect();
        // As written: the holder whole, the items with their own spacing.
        assert_eq!(text, " ● [ ●  •  · ] ", "{text:?}");
        // Formats with no spacing of their own get a space where two touch,
        // the scratchpad's `S` after the last included.
        let (cur, plain) = (f("{n}"), f("{n}"));
        let tight = WsFormats {
            current: &cur,
            plain: &plain,
            urgent: None,
            activity: None,
            empty: None,
        };
        if let Some(n) = outer.ws[0].nest.as_mut() {
            n.scratch = true;
        }
        let text: String = pieces_in(&outer, 0, true, &Opts::default(), &[], Some(&tight))
            .iter()
            .map(|p| p.text.clone())
            .collect();
        assert_eq!(text, "1[1 2 3 S] ", "{text:?}");
        // Without, as ever.
        let names: String = pieces(&outer, 0, true, &Opts::default(), &[])
            .iter()
            .map(|p| p.text.clone())
            .collect();
        assert!(names.contains("[1 2 3 S]"), "{names:?}");
    }

    const TITLE: &str = "✳Features to yank from tuios";

    /// The whole bar as the design builds it: ` ⧉ ` and the workspaces on the
    /// left, stepped down the ladder until they fit beside the clock.
    fn draw(set: &Report, cols: u16, expand_all: bool) -> String {
        let right: Vec<Segment> = vec![
            vec![Piece::new("Tue 29 Sep", Style::Normal)],
            vec![Piece::new("14:42", Style::Normal)],
        ];
        let center: Vec<Segment> = vec![vec![Piece::new(TITLE, Style::Normal)]];
        let placed = fit_nested(
            &|ws| {
                [
                    vec![vec![Piece::new(" ⧉ ", Style::Dim)], ws],
                    center.clone(),
                    right.clone(),
                ]
            },
            set,
            "  ",
            cols,
            expand_all,
            TITLE_FLOOR,
            0,
            None,
            false,
        );
        let mut row = vec![' '; cols as usize];
        for (x, p) in placed {
            for (i, ch) in p.text.chars().enumerate() {
                if let Some(c) = row.get_mut(x as usize + i) {
                    *c = ch;
                }
            }
        }
        let s: String = row.into_iter().collect();
        s.trim_end().to_string()
    }

    fn mock(name: &str) -> String {
        let src = include_str!("../doc/handoffs/done/NESTED_BAR_MOCK.txt");
        src.split("## ")
            .find(|b| b.starts_with(name))
            .unwrap_or_else(|| panic!("no mock {name}"))
            .lines()
            .nth(1)
            .unwrap_or("")
            .trim_end()
            .to_string()
    }

    /// Lines that changed on purpose after the handoff, which
    /// `doc/handoffs/done/NESTED_BAR_MOCK.txt` still records as drawn. A
    /// collapsed holder carries its inner ranma's count of workspaces in use
    /// (2026-09-29, `3:ai[2]`); nothing else in these lines moved. The mock
    /// file stays as the design was handed over.
    const SINCE_HANDOFF: &[(&str, &str)] = &[
        (
            "one level, default, 80",
            " ⧉    1:zsh  2 [1 2 3:ranma 4 5 S]  3:ai[2]  ✳Features to yan… Tue 29 Sep  14:42",
        ),
        (
            "one level, default, 200",
            " ⧉    1:zsh  2 [1:kumiko 2:notebooks 3:ranma 4:ranobe 5:zsh S]  3:ai[2]               ✳Features to yank from tuios                                                                     Tue 29 Sep  14:42",
        ),
        (
            "one level, expand all, 80",
            " ⧉    1:zsh  2 [1 2 3:ranma 4 5 S]  3:ai[2]  ✳Features to yan… Tue 29 Sep  14:42",
        ),
        (
            "two levels, default (inner on 5), 80",
            " ⧉    1:zsh  2 [1 2 3 4 5 [1 2:logs] S]  3:ai[2]  ✳Features t… Tue 29 Sep  14:42",
        ),
        (
            "two levels, default (inner on 5), 200",
            " ⧉    1:zsh  2 [1:kumiko 2:notebooks 3:ranma 4:ranobe 5 [1:htop 2:logs] S]  3:ai[2]   ✳Features to yank from tuios                                                                     Tue 29 Sep  14:42",
        ),
        (
            "two levels, expand all, 80",
            " ⧉    1:zsh  2 [1 2 3:ranma 4 5 S]  3:ai[2]  ✳Features to yan… Tue 29 Sep  14:42",
        ),
        (
            "overflow step 1",
            " ⧉    1:zsh  2 [1:kumiko 2:notebooks 3:ranma 4:ranobe 5:zsh[2… Tue 29 Sep  14:42",
        ),
        (
            "overflow step 2",
            " ⧉    1:zsh  2 [1:kumiko 2:notebooks 3:ranma 4:ranobe 5:zsh[2… Tue 29 Sep  14:42",
        ),
        (
            "overflow step 3",
            " ⧉    1:zsh  2 [1 2 3:ranma 4 5 S]  3:ai[2]  ✳Features to yan… Tue 29 Sep  14:42",
        ),
    ];

    /// The line a case should draw: the handoff's, or its replacement above.
    fn design(name: &str) -> String {
        SINCE_HANDOFF
            .iter()
            .find(|(n, _)| *n == name)
            .map_or_else(|| mock(name), |(_, line)| line.to_string())
    }

    // The handoff computes every bar cell for cell; these hold the spelling
    // and the ladder to it.

    #[test]
    fn one_level_matches_the_design() {
        let s = scenario(1, 3);
        assert_eq!(draw(&s, 80, false), design("one level, default, 80"));
        assert_eq!(draw(&s, 200, false), design("one level, default, 200"));
        assert_eq!(draw(&s, 80, true), design("one level, expand all, 80"));
        assert_eq!(draw(&s, 200, true), design("one level, expand all, 200"));
    }

    #[test]
    fn two_levels_match_the_design() {
        let on5 = scenario(2, 5);
        assert_eq!(
            draw(&on5, 80, false),
            design("two levels, default (inner on 5), 80")
        );
        assert_eq!(
            draw(&on5, 200, false),
            design("two levels, default (inner on 5), 200")
        );
        let on3 = scenario(2, 3);
        assert_eq!(draw(&on3, 80, true), design("two levels, expand all, 80"));
        assert_eq!(draw(&on3, 200, true), design("two levels, expand all, 200"));
    }

    #[test]
    fn every_step_of_the_ladder_matches_the_design() {
        // The design forces each step on two levels, expanding all, at 80
        // columns, so every step shows.
        let s = scenario(2, 3);
        let right: Vec<Segment> = vec![
            vec![Piece::new("Tue 29 Sep", Style::Normal)],
            vec![Piece::new("14:42", Style::Normal)],
        ];
        let center: Vec<Segment> = vec![vec![Piece::new(TITLE, Style::Normal)]];
        for (k, o) in ladder(true).iter().enumerate() {
            let left = vec![
                vec![Piece::new(" ⧉ ", Style::Dim)],
                pieces(&s, 0, true, o, &[]),
            ];
            let placed = crate::bar::fit_floor(&left, &center, &right, "  ", 80, TITLE_FLOOR);
            let mut row = vec![' '; 80];
            for (x, p) in placed {
                for (i, ch) in p.text.chars().enumerate() {
                    row[x as usize + i] = ch;
                }
            }
            let got: String = row.into_iter().collect();
            assert_eq!(
                got.trim_end(),
                design(&format!("overflow step {k}")),
                "step {k}"
            );
        }
    }

    #[test]
    fn an_older_inner_looks_as_today() {
        let mut s = scenario(1, 3);
        for w in &mut s.ws {
            w.nest = None;
        }
        assert_eq!(draw(&s, 80, false), mock("older inner, 80"));
        // A report in a protocol this build does not speak is not one.
        let mut future = scenario(1, 3);
        future.v = PROTOCOL + 1;
        let json = serde_json::to_string(&future).unwrap();
        assert!(Report::parse(&json).is_none());
        assert!(Report::parse(&serde_json::to_string(&scenario(1, 3)).unwrap()).is_some());
    }

    #[test]
    fn urgency_bubbles_up_to_a_collapsed_holder() {
        let mut s = scenario(1, 3);
        s.ws[2].nest.as_mut().unwrap().ws[1].urgent = true;
        let p = pieces(&s, 0, true, &Opts::default(), &[]);
        let ai = p.iter().find(|p| p.text.contains("3:ai")).unwrap();
        assert_eq!(ai.style, Style::WsUrgent);
    }

    #[test]
    fn a_collapsed_holder_counts_what_is_inside() {
        let s = scenario(1, 3);
        let texts = |o: &Opts| -> Vec<String> {
            pieces(&s, 0, true, o, &[])
                .into_iter()
                .map(|p| p.text)
                .collect()
        };
        let t = texts(&Opts::default());
        // 3 is collapsed: its count follows the name, dim, on the same click.
        let i = t.iter().position(|p| p == " 3:ai").unwrap();
        assert_eq!(t[i + 1], "[2] ");
        let p = pieces(&s, 0, true, &Opts::default(), &[]);
        assert_eq!(p[i + 1].style, Style::Dim);
        assert_eq!(p[i + 1].click, Some(Click::Workspace(3)));
        // 2 is open: its workspaces are shown, so no count.
        assert!(t.contains(&" 2 ".to_string()));
        assert!(!t.iter().any(|p| p.starts_with("[5") || p.starts_with("[6")));
        // Out of room, the count goes with the name.
        let bare = texts(&Opts {
            drop_from: Some(0),
            ..Opts::default()
        });
        assert!(bare.contains(&" 3 ".to_string()) && !bare.iter().any(|p| p.contains("[2]")));
        // Only workspaces in use count, and none is no count at all.
        let mut idle = scenario(1, 3);
        for w in &mut idle.ws[2].nest.as_mut().unwrap().ws {
            w.occ = false;
        }
        let t: Vec<String> = pieces(&idle, 0, true, &Opts::default(), &[])
            .into_iter()
            .map(|p| p.text)
            .collect();
        assert!(t.contains(&" 3:ai ".to_string()));
    }

    #[test]
    fn you_are_here_twice() {
        let s = scenario(1, 3);
        let p = pieces(&s, 0, true, &Opts::default(), &[]);
        let style = |t: &str| p.iter().find(|p| p.text == t).unwrap().style;
        assert_eq!(style(" 2 "), Style::WsActive, "the outer's current: filled");
        assert_eq!(
            style("3:ranma"),
            Style::WsInner(None),
            "the inner's: accent text"
        );
        assert_eq!(style("1:kumiko"), Style::WsOccupied);
        // An inner item clicks through its holder.
        let ranma = p.iter().find(|p| p.text == "3:ranma").unwrap();
        assert_eq!(
            ranma.click,
            Some(Click::Nested {
                holder: 2,
                depth: 1,
                path: [3, 0, 0, 0]
            })
        );
        assert_eq!(
            p.iter().find(|p| p.text == "[").unwrap().click,
            Some(Click::Workspace(2))
        );
    }

    #[test]
    fn a_click_paste_needs_the_token_and_one_name() {
        let t = "abc";
        assert_eq!(click_in_paste("ranma-click abc docker", t), Some("docker"));
        assert_eq!(click_in_paste("ranma-click abd docker", t), None);
        assert_eq!(click_in_paste("ranma-click abc docker x", t), None);
        assert_eq!(click_in_paste("ranma-click abc", t), None);
        assert_eq!(click_in_paste("ranma-click  docker", ""), None);
    }

    #[test]
    fn an_action_paste_needs_the_token_and_one_line() {
        let t = "abc";
        let p = String::from_utf8(action_paste(t, "focus next")).unwrap();
        let inner = p
            .strip_prefix("\x1b[200~")
            .unwrap()
            .strip_suffix("\x1b[201~")
            .unwrap();
        assert_eq!(action_in_paste(inner, t), Some("focus next"));
        assert_eq!(action_in_paste("ranma-action abd focus next", t), None);
        assert_eq!(action_in_paste("ranma-action abc ", t), None);
        assert_eq!(
            action_in_paste("ranma-action abc new_pane\nexec x", t),
            None
        );
        assert_eq!(action_in_paste("ranma-actionabc new_pane", t), None);
        assert_eq!(action_in_paste("ranma-action  new_pane", ""), None);
        assert_eq!(action_in_paste("ranma-click abc docker", t), None);
        assert_eq!(click_in_paste("hello", t), None);
    }

    #[test]
    fn the_hello_and_its_answer() {
        let reply = hello_reply();
        assert_eq!(outer_in(&reply), Some(PROTOCOL));
        // A version-1 inner reads the digits after `ranma;` and wants 1.
        let text = String::from_utf8_lossy(&reply);
        assert!(text.contains(";ranma;1;"), "{text:?}");
        // A version-1 outer answers with one number.
        assert_eq!(outer_in(b"\x1b]51377;ranma;1\x07"), Some(1));
        assert!(speaks(1) && speaks(PROTOCOL) && !speaks(PROTOCOL + 1) && !speaks(0));
        let mut noise = b"\x1b]11;rgb:1e1e/1e1e/2e2e\x07".to_vec();
        noise.extend(&reply);
        noise.extend(b"\x1b[?62;c");
        assert_eq!(outer_in(&noise), Some(PROTOCOL));
        assert_eq!(outer_in(b"\x1b]11;rgb:0/0/0\x07\x1b[?62;c"), None);
        // What leaves the stripped input is nothing of it.
        assert!(crate::hostcolors::leftover_input(&noise).is_empty());
    }

    #[test]
    fn the_outer_colours_ride_ahead_of_the_answer() {
        let colors = crate::theme::load("default", &[]).unwrap().colors;
        let mut input = b"\x1b]11;rgb:0/0/0\x07".to_vec();
        input.extend(colors_osc(&colors));
        input.extend(hello_reply());
        input.extend(b"\x1b[?62;c");
        let got = outer_colors_in(&input).unwrap();
        assert_eq!(colors.overlay(&got), colors);
        assert_eq!(
            got.len(),
            serde_json::to_value(&colors)
                .unwrap()
                .as_object()
                .unwrap()
                .len()
        );
        // The answer is still found, and nothing is left to be typed.
        assert_eq!(outer_in(&input), Some(PROTOCOL));
        assert!(crate::hostcolors::leftover_input(&input).is_empty());
        // An outer that sends none, and one whose message is not an object.
        assert_eq!(outer_colors_in(&hello_reply()), None);
        assert_eq!(outer_colors_in(b"\x1b]51377;colors;[1]\x07"), None);
    }

    #[test]
    fn a_report_round_trips_through_its_osc() {
        let s = scenario(2, 5);
        let bytes = report_osc(&s);
        let text = String::from_utf8(bytes).unwrap();
        let json = text
            .strip_prefix("\x1b]51377;report;")
            .and_then(|t| t.strip_suffix('\x07'))
            .unwrap();
        assert!(!json.contains(['\x07', '\x1b']));
        assert_eq!(Report::parse(json), Some(s));
    }

    // ---- the compact label, against doc/handoffs/done/UNFOCUSED_BAR_MOCK.txt ----

    const PANE: PaneId = 7;

    /// The handoff's scenario: `1:zsh 2:nvim 3:logs` and the scratchpad,
    /// current `2:nvim`, on `pc`.
    fn unfocused(urgent: bool, wm: bool, sessions: bool, nested: Option<bool>) -> Report {
        let mut r = report(2, vec![ws(1, "zsh"), ws(2, "nvim"), ws(3, "logs")]);
        r.session = "main".into();
        r.scratch = true;
        if urgent {
            r.ws[2].urgent = true;
        }
        if wm {
            r.mode = "wm".into();
        }
        if sessions {
            r.sessions = 2;
            r.session = "work".into();
        }
        if let Some(bell) = nested {
            let mut vps = report(1, vec![ws(1, "zsh"), ws(2, "htop")]);
            vps.ws[1].urgent = bell;
            r.ws[2] = ws(3, "vps");
            r.ws[2].nest = Some(Box::new(vps));
        }
        r
    }

    fn text(seg: &[Piece]) -> String {
        seg.iter().map(|p| p.text.as_str()).collect()
    }

    /// A bottom edge `w` cells wide, as the outer draws it.
    fn edge(r: &Report, w: u16) -> (Option<usize>, String) {
        match on_edge(r, "pc", w, PANE) {
            None => (None, format!("╰{}╯", "─".repeat(w as usize - 2))),
            Some((dx, k, l)) => (
                Some(k),
                format!("╰{} {} ─╯", "─".repeat(dx as usize - 1), text(&l)),
            ),
        }
    }

    fn unfocused_mock() -> &'static str {
        include_str!("../doc/handoffs/done/UNFOCUSED_BAR_MOCK.txt")
    }

    /// The rows of a mock block, by its exact title.
    fn block(title: &str) -> Vec<&'static str> {
        let src = unfocused_mock();
        let head = format!("## {title}\n");
        let at = src.find(&head).unwrap_or_else(|| panic!("no mock {title}")) + head.len();
        src[at..]
            .lines()
            .take_while(|l| !l.starts_with("## "))
            .collect()
    }

    fn left(row: &str, w: u16) -> String {
        row.chars().take(w as usize).collect()
    }

    #[test]
    fn the_label_steps_down_the_handoffs_ladder() {
        let variants = [
            ("plain", unfocused(false, false, false, None)),
            ("urgent", unfocused(true, false, false, None)),
            ("wm+sessions", unfocused(false, true, true, None)),
        ];
        let mut seen = 0;
        for (name, r) in &variants {
            for w in [100u16, 34, 28, 22, 18, 12, 10] {
                let (k, row) = edge(r, w);
                let k = k.expect("room for a label");
                let title = format!("ladder, {name}, {w} cols, step {k}");
                assert_eq!(row, block(&title)[0], "{title}");
                seen += 1;
            }
        }
        assert_eq!(seen, 21);
    }

    #[test]
    fn the_label_on_the_unfocused_panes_edge() {
        let cases: [(&str, Report, &[u16]); 6] = [
            (
                "inner",
                unfocused(false, false, false, None),
                &[100, 60, 40],
            ),
            (
                "3:logs urgent, inner",
                unfocused(true, false, false, None),
                &[100, 60, 40],
            ),
            (
                "WM mode, inner",
                unfocused(false, true, false, None),
                &[60, 40],
            ),
            (
                "two sessions, inner",
                unfocused(false, false, true, None),
                &[60, 40],
            ),
            (
                "two levels, 3 holds vps, inner",
                unfocused(false, false, false, Some(false)),
                &[60, 40],
            ),
            (
                "two levels, bell inside vps, inner",
                unfocused(false, false, false, Some(true)),
                &[40],
            ),
        ];
        for (name, r, widths) in &cases {
            for w in widths.iter() {
                let title = format!("{name} {w}");
                // The bottom border: after the top border and seven rows.
                let mock = left(block(&title)[8], *w);
                assert_eq!(edge(r, *w).1, mock, "{title}");
            }
        }
    }

    #[test]
    fn with_no_border_the_label_ends_the_panes_last_row() {
        let r = unfocused(true, false, false, None);
        for w in [60u16, 40] {
            let title = format!("fallback in the row, inner {w}");
            // The mock draws the boxes anyway: the row inside them is the pane's.
            let row: String = left(block(&title)[7], w)
                .chars()
                .skip(1)
                .take(w as usize - 2)
                .collect();
            let (dx, _, l) = in_row(&r, "pc", w - 2, PANE).unwrap();
            let drawn = format!(" {} ", text(&l));
            assert_eq!(
                dx as usize + drawn.chars().count(),
                w as usize - 2,
                "{title}"
            );
            assert_eq!(
                row.chars().skip(dx as usize).collect::<String>(),
                drawn,
                "{title}"
            );
        }
    }

    #[test]
    fn the_labels_colours_and_clicks() {
        let r = unfocused(true, true, true, None);
        let l = label(&r, "pc", 0, PANE);
        let style = |t: &str| l.iter().find(|p| p.text == t).unwrap().style;
        assert_eq!(style(" WM "), Style::Mode);
        assert_eq!(style("pc"), Style::Normal);
        assert_eq!(style(":work"), Style::Dim);
        assert_eq!(style("1:zsh"), Style::Dim);
        assert_eq!(style("2:nvim"), Style::WsHolder);
        assert_eq!(style("3:logs"), Style::WsUrgent);
        assert_eq!(style("S"), Style::Dim);
        assert_eq!(style("["), Style::Dim);
        // At the narrowest the host carries the urgency.
        assert_eq!(
            label(&r, "pc", 5, PANE).last().unwrap().style,
            Style::WsUrgent
        );
        let calm = unfocused(false, false, false, None);
        assert_eq!(
            label(&calm, "pc", 5, PANE).last().unwrap().style,
            Style::Normal
        );
        // A workspace goes there; the rest focuses the pane.
        let click = |t: &str| l.iter().find(|p| p.text == t).unwrap().click;
        assert_eq!(click("3:logs"), Some(Click::InPane { pane: PANE, n: 3 }));
        assert_eq!(click("S"), Some(Click::InPane { pane: PANE, n: 0 }));
        assert_eq!(click("pc"), Some(Click::Pane(PANE)));
        assert_eq!(click("]"), Some(Click::Pane(PANE)));
        // An edge too short for a cell of label gets none.
        assert!(on_edge(&r, "pc", 6, PANE).is_none());
    }

    #[test]
    fn a_shown_scratchpad_stays_as_the_current_workspace_would() {
        let mut r = unfocused(false, false, false, None);
        r.current = 0;
        r.scratch_shown = true;
        assert_eq!(text(&label(&r, "pc", 3, PANE)), "pc [S]");
        assert_eq!(text(&label(&r, "pc", 4, PANE)), "pc [S]");
        assert_eq!(
            label(&r, "pc", 4, PANE).last().map(|p| p.text.as_str()),
            Some("]")
        );
        // Empty workspaces are left out; with nothing left, so are the brackets.
        let idle = report(
            1,
            vec![Ws {
                occ: false,
                ..ws(1, "zsh")
            }],
        );
        assert_eq!(text(&label(&idle, "pc", 0, PANE)), "pc [1:zsh]");
        assert_eq!(text(&label(&report(9, vec![]), "pc", 0, PANE)), "pc");
    }

    /// An outer on `1:zsh` with a ranma reached by ssh from its scratchpad
    /// (`1:claude 2:zsh`).
    fn ssh_in_scratchpad(shown: bool) -> Report {
        let mut r = report(if shown { 0 } else { 1 }, vec![ws(1, "zsh")]);
        r.scratch = true;
        r.scratch_shown = shown;
        r.scratch_nest = Some(Box::new(report(1, vec![ws(1, "claude"), ws(2, "zsh")])));
        r
    }

    fn chips(labels: &[&str], focused: usize) -> Vec<Chip> {
        labels
            .iter()
            .enumerate()
            .map(|(i, l)| Chip {
                label: (*l).into(),
                focused: i == focused,
            })
            .collect()
    }

    /// The strip follows focus inward: the innermost ranma with two panes
    /// or more, skipping one with a single pane, and none when no level
    /// below has two (the outer then draws its own).
    #[test]
    fn the_strip_shows_the_innermost_ranma_with_two_panes() {
        let mut work = report(1, vec![ws(1, "zsh")]);
        work.panes = chips(&["claude", "zsh"], 1);
        let mut vps = report(1, vec![ws(1, "htop")]);
        vps.panes = chips(&["htop"], 0);
        assert_eq!(strip_of(&[&work]).map(<[Chip]>::len), Some(2));
        assert_eq!(
            strip_of(&[&work, &vps]).map(|c| c[0].label.as_str()),
            Some("claude")
        );
        vps.panes = chips(&["htop", "logs"], 0);
        assert_eq!(
            strip_of(&[&work, &vps]).map(|c| c[1].label.as_str()),
            Some("logs")
        );
        assert!(strip_of(&[&report(1, vec![])]).is_none());
        assert!(strip_of(&[]).is_none());
    }

    /// A report from a build without `panes` still parses, with none.
    #[test]
    fn a_report_without_panes_parses() {
        let r = Report::parse(r#"{"v":2,"ws":[]}"#).unwrap();
        assert!(r.panes.is_empty());
        assert!(r.modules.is_empty());
    }

    #[test]
    fn modules_go_out_by_style_name_and_come_back_in_this_theme() {
        use crate::theme::{Attrs, Color};
        let git = RoleDef {
            fg: Some(Color::Rgb(255, 136, 0)),
            bg: None,
            styles: Attrs::bold(),
            left: None,
            right: None,
            padding_left: 0,
            padding_right: 0,
            separator: None,
        };
        let roles = BTreeMap::from([("git".to_string(), git)]);
        let seg = vec![
            Piece::new(" main", Style::Role(git)),
            Piece::new(" +2", Style::Urgent),
            Piece::new(" ws", Style::WsActive),
        ];
        let w = to_wire(&seg, &roles);
        let styles: Vec<&str> = w.iter().map(|p| p.style.as_str()).collect();
        assert_eq!(styles, ["git", "urgent", ""]);
        let back = from_wire(&w, &roles);
        assert_eq!(back[0].style, Style::Role(git));
        assert_eq!(back[1].style, Style::Urgent);
        assert_eq!(back[2].style, Style::Normal);
        // Another theme, without the role: plain, never an error.
        assert_eq!(from_wire(&w, &BTreeMap::new())[0].style, Style::Normal);

        let mut r = report(1, Vec::new());
        assert!(
            !String::from_utf8(report_osc(&r))
                .unwrap()
                .contains("modules"),
            "nothing on the wire when there is nothing to say"
        );
        r.modules.insert("git".into(), w);
        let bytes = report_osc(&r);
        let json = std::str::from_utf8(&bytes).unwrap();
        let json = json
            .strip_prefix("\x1b]51377;report;")
            .and_then(|j| j.strip_suffix('\x07'))
            .unwrap();
        assert_eq!(Report::parse(json).unwrap(), r);
    }

    /// The scratchpad holds a ranma like a workspace does: shown, `S`
    /// expands and the ranma there is on the path; hidden, it collapses
    /// to a count.
    #[test]
    fn a_ranma_in_the_scratchpad_expands_its_s() {
        let shown = ssh_in_scratchpad(true);
        assert!(expands(&shown, false));
        assert_eq!(
            text(&pieces(&shown, 0, true, &Opts::default(), &[])),
            " 1:zsh  S [1:claude 2:zsh] "
        );
        assert_eq!(shown.on_path().map(|r| r.ws.len()), Some(2));

        let hidden = ssh_in_scratchpad(false);
        assert!(!expands(&hidden, false));
        assert!(expands(&hidden, true), "nested = all expands it anyway");
        assert!(hidden.on_path().is_none());
        assert_eq!(
            text(&pieces(&hidden, 0, true, &Opts::default(), &[])),
            " 1:zsh  S[2] "
        );
    }

    /// A click inside an expanded `S` reaches that ranma through the
    /// scratchpad, holder 0; `S` itself still toggles it.
    #[test]
    fn clicks_in_an_expanded_s_go_through_the_scratchpad() {
        let set = ssh_in_scratchpad(true);
        let seg = pieces(&set, 0, true, &Opts::default(), &[]);
        let click = |t: &str| seg.iter().find(|p| p.text == t).and_then(|p| p.click);
        assert_eq!(
            click("2:zsh"),
            Some(Click::Nested {
                holder: 0,
                depth: 1,
                path: [2, 0, 0, 0],
            })
        );
        assert_eq!(click(" S "), Some(Click::Workspace(0)));
    }

    /// One level further in, the inner scratchpad's ranma is on the path
    /// too, and its urgency reaches a collapsed `S`.
    #[test]
    fn a_ranma_in_an_inner_scratchpad_is_on_the_path() {
        let mut inner = ssh_in_scratchpad(true);
        let mut outer = report(2, vec![ws(1, "zsh"), ws(2, "ssh")]);
        outer.ws[1].nest = Some(Box::new(inner.clone()));
        assert_eq!(
            text(&pieces(&outer, 0, true, &Opts::default(), &[])),
            " 1:zsh  2 [1:zsh S [1:claude 2:zsh]] "
        );
        inner.scratch_shown = false;
        inner.current = 1;
        inner.scratch_nest.as_mut().unwrap().ws[1].urgent = true;
        let s = pieces(&inner, 1, true, &Opts::default(), &[2])
            .into_iter()
            .find(|p| p.text == "S")
            .map(|p| p.style);
        assert_eq!(s, Some(Style::WsUrgent));
    }

    /// The compact label counts the scratchpad's ranma as it counts a
    /// workspace's, and marks it urgent.
    #[test]
    fn the_label_counts_a_ranma_in_the_scratchpad() {
        let mut r = ssh_in_scratchpad(false);
        assert_eq!(text(&label(&r, "pc", 0, PANE)), "pc [1:zsh S[2]]");
        assert_eq!(text(&label(&r, "pc", 1, PANE)), "pc [1:zsh S]");
        r.scratch_nest.as_mut().unwrap().ws[0].urgent = true;
        assert_eq!(text(&label(&r, "pc", 3, PANE)), "pc [1:zsh S]");
    }

    /// An outer that predates the field reads the report as before.
    #[test]
    fn a_report_without_scratch_nest_still_parses() {
        let mut r = ssh_in_scratchpad(true);
        r.scratch_nest = None;
        let json = serde_json::to_string(&r)
            .unwrap()
            .replace(",\"scratch_nest\":null", "");
        assert!(!json.contains("scratch_nest"));
        assert_eq!(Report::parse(&json), Some(r));
    }
}
