//! `export_settings`: what the settings panel saved (`settings.toml`), moved
//! into files a person keeps, so their configuration lives in one place (their
//! dotfiles) and not split between it and ranma's own file.
//!
//! Two ways, both planned here as whole file contents before anything is
//! written, and written through symlinks (a dotfiles checkout links
//! `init.lua` and `themes/` in; a write by rename would replace the link):
//!
//! - **files** writes files of ranma's own for the person to load: a Lua
//!   module, `lua/panel_settings.lua`, holding one `ranma.set`, and, when
//!   theme keys were saved, a theme over the one in use
//!   (`themes/<theme>-panel.toml`, which `inherits` it). Theme keys stay
//!   TOML: they are not Lua options (DESIGN.md). Nothing a person wrote is
//!   touched; a file of that name that ranma did not write is refused.
//! - **merge** edits the person's own files: a value a top-level
//!   `ranma.set { ... }` in `init.lua` already sets as a literal is
//!   replaced where it is, the rest go into one block at the end of
//!   `init.lua` (the same block on the next export), and theme keys go into
//!   the theme file in use, comments and layout kept. A built-in theme has no
//!   file to edit, so it gets the overlay the files way writes.
//!
//! The app asks before either, verifies a merge by loading the configuration
//! without `settings.toml` ([`mismatches`]) and puts the files back when it
//! does not come out the same.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use full_moon::ast::punctuated::Pair;
use full_moon::ast::{
    Call, Expression, Field, FunctionArgs, Index, Prefix, Stmt, Suffix, TableConstructor,
};
use full_moon::node::Node;
use full_moon::tokenizer::{TokenReference, TokenType};
use toml::{Table, Value};

use crate::options::{Home, Layers, Opt};

/// The module the files way writes, under the config dir's `lua/`.
pub const LUA_MODULE: &str = "panel_settings";

/// The first line of every file ranma writes here: how it knows a file of
/// its own (rewritten on the next export) from a person's (never touched).
const MARK_LUA: &str = "-- Written by ranma's export_settings";
const MARK_TOML: &str = "# Written by ranma's export_settings";

/// The comment over the block a merge appends to `init.lua`. The next merge
/// finds the block by it and adds to it rather than append another.
pub const MERGE_MARK: &str = "-- Saved in ranma's settings panel; export_settings merged it here.";

/// How the export goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Files,
    Merge,
}

impl Mode {
    pub const NAMES: [(&'static str, Mode); 2] = [("files", Mode::Files), ("merge", Mode::Merge)];

    pub fn name(self) -> &'static str {
        match self {
            Mode::Files => "files",
            Mode::Merge => "merge",
        }
    }
}

/// What the panel saved, as the options it sets: each key dotted, as the
/// panel names it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Saved {
    pub set: Vec<(String, Value)>,
    pub theme: Vec<(String, Value)>,
    /// Keys `settings.toml` holds that name no option known now (a plugin
    /// that did not load): not exported, since `ranma.set` would refuse
    /// them, and left in `settings.toml`.
    pub kept: Vec<String>,
}

impl Saved {
    pub fn is_empty(&self) -> bool {
        self.set.is_empty() && self.theme.is_empty()
    }

    /// Every option exported, dotted, for messages and for clearing.
    pub fn keys(&self) -> Vec<String> {
        self.set
            .iter()
            .chain(&self.theme)
            .map(|(k, _)| k.clone())
            .collect()
    }
}

/// What the panel saved, read from the layers the configuration loaded.
pub fn saved(options: &[Opt], layers: &Layers) -> Saved {
    let mut out = Saved::default();
    let mut rest_set = layers.panel_set.clone();
    let mut rest_theme = layers.panel_theme.clone();
    for o in options {
        let (panel, rest, into) = match o.home {
            Home::Init => (&layers.panel_set, &mut rest_set, &mut out.set),
            Home::Theme => (&layers.panel_theme, &mut rest_theme, &mut out.theme),
        };
        if let Some(v) = crate::options::get(panel, &o.key) {
            into.push((o.key.clone(), v.clone()));
            crate::options::remove(rest, &o.key);
        }
    }
    for (prefix, rest) in [("", &rest_set), ("theme.", &rest_theme)] {
        let mut keys = Vec::new();
        leaf_keys(rest, "", &mut keys);
        out.kept
            .extend(keys.into_iter().map(|k| format!("{prefix}{k}")));
    }
    out
}

fn leaf_keys(t: &Table, prefix: &str, out: &mut Vec<String>) {
    for (k, v) in t {
        let key = format!("{prefix}{k}");
        match v {
            Value::Table(sub) if !sub.is_empty() => leaf_keys(sub, &format!("{key}."), out),
            _ => out.push(key),
        }
    }
}

// Lua literals ---------------------------------------------------------------

const LUA_KEYWORDS: [&str; 22] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in",
    "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

/// A table key as Lua writes it: bare when it is a name, `["..."]` otherwise.
pub fn lua_key(k: &str) -> String {
    let name = k
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !LUA_KEYWORDS.contains(&k);
    if name {
        k.to_string()
    } else {
        format!("[{}]", lua_string(k))
    }
}

/// A string as a double-quoted Lua literal. Control bytes are written as
/// decimal escapes, which every Lua reads; other UTF-8 is written as is.
pub fn lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\{:03}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// How wide a table is written on one line before it is broken into lines.
const INLINE_MAX: usize = 72;

/// A value as a Lua literal. `indent` is the indentation of the line the
/// value starts on, `unit` one level of it: a table too wide for one line is
/// written a field a line, one level in.
pub fn lua_value(v: &Value, indent: &str, unit: &str) -> String {
    match v {
        Value::String(s) => lua_string(s),
        Value::Integer(n) => n.to_string(),
        Value::Float(f) => lua_float(*f),
        Value::Boolean(b) => b.to_string(),
        Value::Datetime(d) => lua_string(&d.to_string()),
        Value::Array(items) => {
            let inline: Vec<String> = items.iter().map(|i| lua_value(i, "", unit)).collect();
            let one = format!("{{ {} }}", inline.join(", "));
            if items.is_empty() {
                "{}".into()
            } else if one.len() <= INLINE_MAX && !one.contains('\n') {
                one
            } else {
                let inner = format!("{indent}{unit}");
                let lines: Vec<String> = items
                    .iter()
                    .map(|i| format!("{inner}{},\n", lua_value(i, &inner, unit)))
                    .collect();
                format!("{{\n{}{indent}}}", lines.concat())
            }
        }
        Value::Table(t) => {
            if t.is_empty() {
                return "{}".into();
            }
            let inline: Vec<String> = t
                .iter()
                .map(|(k, v)| format!("{} = {}", lua_key(k), lua_value(v, "", unit)))
                .collect();
            let one = format!("{{ {} }}", inline.join(", "));
            if one.len() <= INLINE_MAX && !one.contains('\n') {
                one
            } else {
                format!(
                    "{{\n{}{indent}}}",
                    lua_fields(t, &format!("{indent}{unit}"), unit)
                )
            }
        }
    }
}

/// A table's fields, a line each at `indent`, each ending in a comma.
pub fn lua_fields(t: &Table, indent: &str, unit: &str) -> String {
    t.iter()
        .map(|(k, v)| format!("{indent}{} = {},\n", lua_key(k), lua_value(v, indent, unit)))
        .collect()
}

fn lua_float(f: f64) -> String {
    if f.is_nan() {
        "(0/0)".into()
    } else if f.is_infinite() {
        if f > 0.0 { "math.huge" } else { "-math.huge" }.into()
    } else {
        // Debug keeps a `.0` on a whole number, so Lua reads a float back.
        format!("{f:?}")
    }
}

/// Keys and values as one nested table, `wm_mode.sticky` under `wm_mode`.
fn nested(pairs: &[(String, Value)]) -> Table {
    let mut t = Table::new();
    for (k, v) in pairs {
        crate::options::set(&mut t, k, v.clone());
    }
    t
}

// Plans -----------------------------------------------------------------------

/// One file an export writes: what it held (`None`: it did not exist) and
/// what it will hold.
#[derive(Debug, Clone, PartialEq)]
pub struct Write {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: String,
}

/// Everything an export will do, worked out before any of it is done.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub mode: Mode,
    pub writes: Vec<Write>,
    /// The options exported, dotted.
    pub keys: Vec<String>,
    /// The theme the exported configuration selects, when the export made
    /// or changed an overlay over the one in use: the one option whose value
    /// is meant to come out different.
    pub theme: Option<String>,
}

impl Plan {
    /// The files it changes, for the question asked before a merge.
    pub fn paths(&self) -> Vec<&Path> {
        self.writes.iter().map(|w| w.path.as_path()).collect()
    }
}

/// What the file at `path` holds, or `None` when there is none.
fn read_opt(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn own(text: &str, mark: &str) -> bool {
    text.starts_with(mark)
}

/// Plan the files way. `theme` is the theme the configuration selects
/// without a profile (what an overlay inherits).
pub fn plan_files(dir: &Path, saved: &Saved, theme: &str) -> Result<Plan> {
    if saved.is_empty() {
        bail!("the settings panel has saved nothing to export");
    }
    let mut writes = Vec::new();
    let mut set = saved.set.clone();
    let overlay = if saved.theme.is_empty() {
        None
    } else {
        let (w, name) = overlay_write(dir, theme, &saved.theme)?;
        writes.push(w);
        set.retain(|(k, _)| k != "theme");
        set.push(("theme".into(), Value::String(name.clone())));
        Some(name)
    };

    let path = dir.join("lua").join(format!("{LUA_MODULE}.lua"));
    let before = read_opt(&path)?;
    let mut table = match &before {
        Some(text) if own(text, MARK_LUA) => read_module(text)
            .with_context(|| format!("reading back {}, which an export wrote", path.display()))?,
        Some(_) => bail!(
            "{} is not one ranma wrote; move it away, or export with merge",
            path.display()
        ),
        None => Table::new(),
    };
    for (k, v) in &set {
        crate::options::set(&mut table, k, v.clone());
    }
    let after = format!(
        "{MARK_LUA} from what the settings panel saved.\n\
         -- Load it from the end of init.lua: require(\"{LUA_MODULE}\")\n\
         -- Exporting again adds what the panel saves next and keeps what is here,\n\
         -- so edit it by hand if you like, as long as it stays one ranma.set of\n\
         -- plain values.\n\
         ranma.set({{\n{}}})\n",
        lua_fields(&table, "\t", "\t")
    );
    writes.insert(
        0,
        Write {
            path,
            before,
            after,
        },
    );
    Ok(Plan {
        mode: Mode::Files,
        writes,
        keys: saved.keys(),
        theme: overlay,
    })
}

/// Read back a module the files way wrote: run it with a `ranma.set` that
/// only keeps its table, and nothing else to call.
fn read_module(text: &str) -> Result<Table> {
    use mlua::LuaSerdeExt;
    let lua = mlua::Lua::new();
    let got: std::rc::Rc<std::cell::RefCell<Table>> = Default::default();
    let run = || -> mlua::Result<()> {
        let into = got.clone();
        let set = lua.create_function(move |lua, t: mlua::Value| {
            let json: serde_json::Value = lua.from_value(t)?;
            let v: Value = Value::try_from(json).map_err(mlua::Error::external)?;
            match v {
                Value::Table(t) => {
                    crate::theme::merge_into(&mut into.borrow_mut(), t);
                    Ok(())
                }
                _ => Err(mlua::Error::runtime("ranma.set takes a table")),
            }
        })?;
        let ranma = lua.create_table()?;
        ranma.set("set", set)?;
        let env = lua.create_table()?;
        env.set("ranma", ranma)?;
        lua.load(text)
            .set_name("@panel_settings.lua")
            .set_environment(env)
            .exec()
    };
    run().map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(got.take())
}

/// The theme over `theme` that holds the saved theme keys: `theme` itself
/// when it is an overlay an export wrote, else `<theme>-panel`.
fn overlay_write(dir: &Path, theme: &str, keys: &[(String, Value)]) -> Result<(Write, String)> {
    let themes = dir.join("themes");
    let own_theme = themes.join(format!("{theme}.toml"));
    let (name, path) = match read_opt(&own_theme)? {
        Some(text) if own(&text, MARK_TOML) => (theme.to_string(), own_theme),
        _ => {
            let name = format!("{theme}-panel");
            (name.clone(), themes.join(format!("{name}.toml")))
        }
    };
    let before = read_opt(&path)?;
    let mut table = match &before {
        Some(text) if own(text, MARK_TOML) => text
            .parse::<Table>()
            .with_context(|| format!("parsing {}", path.display()))?,
        Some(_) => bail!(
            "{} is not one ranma wrote; move it away to export the theme keys",
            path.display()
        ),
        None => {
            let mut t = Table::new();
            t.insert("inherits".into(), Value::String(theme.to_string()));
            t
        }
    };
    let inherits = table.remove("inherits");
    crate::theme::merge_into(&mut table, nested(keys));
    let body = toml::to_string(&table).context("writing the theme")?;
    let inherits = match inherits {
        Some(Value::String(s)) => s,
        _ => theme.to_string(),
    };
    let after = format!(
        "{MARK_TOML} from what the settings panel saved:\n\
         # the theme `{inherits}`, with the keys below over it. Exporting again adds\n\
         # what the panel saves next and keeps what is here.\n\
         inherits = {}\n\n{body}",
        Value::String(inherits.clone())
    );
    Ok((
        Write {
            path,
            before,
            after,
        },
        name,
    ))
}

/// Plan the merge. `theme` is as for [`plan_files`]; `theme_file` is the
/// file it is read from when that is one of the person's own (under the
/// config dir), which a merge edits in place.
pub fn plan_merge(
    dir: &Path,
    saved: &Saved,
    theme: &str,
    theme_file: Option<&Path>,
) -> Result<Plan> {
    if saved.is_empty() {
        bail!("the settings panel has saved nothing to export");
    }
    let mut writes = Vec::new();
    let mut set = saved.set.clone();
    let mut overlay = None;
    if !saved.theme.is_empty() {
        let own_overlay = theme_file
            .map(|p| read_opt(p).map(|t| t.is_some_and(|t| own(&t, MARK_TOML))))
            .transpose()?
            .unwrap_or(false);
        match theme_file {
            Some(path) if !own_overlay => {
                let before = std::fs::read_to_string(path)
                    .with_context(|| format!("reading {}", path.display()))?;
                let after = edit_theme(&before, &saved.theme)
                    .with_context(|| format!("editing {}", path.display()))?;
                writes.push(Write {
                    path: path.to_path_buf(),
                    before: Some(before),
                    after,
                });
            }
            _ => {
                let (w, name) = overlay_write(dir, theme, &saved.theme)?;
                writes.push(w);
                set.retain(|(k, _)| k != "theme");
                set.push(("theme".into(), Value::String(name.clone())));
                overlay = Some(name);
            }
        }
    }
    if !set.is_empty() {
        let path = dir.join("init.lua");
        let before = read_opt(&path)?;
        let after = edit_init(before.as_deref().unwrap_or(""), &set)
            .with_context(|| format!("editing {}", path.display()))?;
        writes.insert(
            0,
            Write {
                path,
                before,
                after,
            },
        );
    }
    Ok(Plan {
        mode: Mode::Merge,
        writes,
        keys: saved.keys(),
        theme: overlay,
    })
}

// Editing init.lua --------------------------------------------------------------

/// Where a `ranma.set` table says something: a field's value, by its dotted
/// path from the call.
#[derive(Debug)]
struct Site {
    path: Vec<String>,
    /// The value's bytes.
    start: usize,
    end: usize,
    /// A plain value (a string, number, boolean or a table of them), which
    /// an export may write over; anything else is code a person meant.
    literal: bool,
    /// The value is a table constructor: where a new field goes in it.
    table: Option<Slot>,
}

/// Where a field is added to a table constructor.
#[derive(Debug, Clone)]
struct Slot {
    /// Just after its last field and that field's separator, or after `{`
    /// when it has none.
    at: usize,
    /// The last field has no separator: one goes in first.
    needs_sep: bool,
    /// The indentation its fields are written at.
    indent: String,
}

/// A top-level `ranma.set { ... }` (or `ranma.set({ ... })`) in init.lua.
#[derive(Debug)]
struct SetCall {
    sites: Vec<Site>,
    slot: Slot,
    /// It is the block an earlier merge appended (`MERGE_MARK` over it).
    marked: bool,
}

fn pos_start(n: &impl Node) -> Option<usize> {
    n.start_position().map(|p| p.bytes())
}

fn pos_end(n: &impl Node) -> Option<usize> {
    n.end_position().map(|p| p.bytes())
}

fn token_text(t: &TokenReference) -> String {
    t.token().to_string()
}

/// The indentation of the line `at` is on.
fn line_indent(src: &str, at: usize) -> String {
    let line_start = src[..at].rfind('\n').map_or(0, |i| i + 1);
    src[line_start..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// One level of indentation as the file writes it: a tab, or the fewest
/// spaces any line starts with. A tab when it says nothing.
fn indent_unit(src: &str) -> String {
    let mut spaces = usize::MAX;
    for line in src.lines() {
        if line.starts_with('\t') {
            return "\t".into();
        }
        let n = line.chars().take_while(|c| *c == ' ').count();
        if n > 0 && n < line.len() {
            spaces = spaces.min(n);
        }
    }
    if spaces == usize::MAX {
        "\t".into()
    } else {
        " ".repeat(spaces)
    }
}

fn literal(e: &Expression) -> bool {
    match e {
        Expression::String(_) | Expression::Number(_) => true,
        Expression::Symbol(t) => matches!(token_text(t).as_str(), "true" | "false"),
        Expression::UnaryOperator { unop, expression } => {
            unop.to_string().trim() == "-" && matches!(**expression, Expression::Number(_))
        }
        Expression::TableConstructor(t) => t.fields().iter().all(|f| match f {
            Field::NameKey { value, .. } => literal(value),
            Field::NoKey(value) => literal(value),
            Field::ExpressionKey { key, value, .. } => {
                matches!(**key, Expression::String(_)) && literal(value)
            }
            #[allow(unreachable_patterns)]
            _ => false,
        }),
        _ => false,
    }
}

/// A field's key as a name: `name = `, or `["name"] = ` with a plain
/// string. `None` for anything an export cannot be sure of.
fn field_key(f: &Field) -> Option<(String, &Expression)> {
    match f {
        Field::NameKey { key, value, .. } => Some((token_text(key), value)),
        Field::ExpressionKey { key, value, .. } => match &**key {
            Expression::String(t) => match t.token_type() {
                TokenType::StringLiteral {
                    literal,
                    multi_line_depth: 0,
                    ..
                } if !literal.contains('\\') => Some((literal.to_string(), value)),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

fn slot(src: &str, t: &TableConstructor, unit: &str) -> Option<Slot> {
    let (open, _close) = t.braces().tokens();
    match t.fields().pairs().last() {
        None => {
            let at = pos_end(open)?;
            Some(Slot {
                at,
                needs_sep: false,
                indent: format!("{}{unit}", line_indent(src, at)),
            })
        }
        Some(pair) => {
            let (field, sep) = match pair {
                Pair::End(f) => (f, None),
                Pair::Punctuated(f, s) => (f, Some(s)),
            };
            let indent = line_indent(src, pos_start(field)?);
            let at = match sep {
                Some(s) => pos_end(s)?,
                None => pos_end(field)?,
            };
            Some(Slot {
                at,
                needs_sep: sep.is_none(),
                indent,
            })
        }
    }
}

fn walk(src: &str, t: &TableConstructor, path: &[String], unit: &str, out: &mut Vec<Site>) {
    for f in t.fields().iter() {
        let Some((name, value)) = field_key(f) else {
            continue;
        };
        let (Some(start), Some(end)) = (pos_start(value), pos_end(value)) else {
            continue;
        };
        let mut p = path.to_vec();
        p.push(name);
        let table = match value {
            Expression::TableConstructor(sub) => {
                walk(src, sub, &p, unit, out);
                slot(src, sub, unit)
            }
            _ => None,
        };
        out.push(Site {
            path: p,
            start,
            end,
            literal: literal(value),
            table,
        });
    }
}

/// The top-level `ranma.set` calls in `src`, in order.
fn set_calls(src: &str, unit: &str) -> Result<Vec<SetCall>> {
    let ast = full_moon::parse(src).map_err(|errs| {
        anyhow::anyhow!(
            "it is not valid Lua: {}",
            errs.first().map(|e| e.to_string()).unwrap_or_default()
        )
    })?;
    let mut out = Vec::new();
    for stmt in ast.nodes().stmts() {
        let Stmt::FunctionCall(call) = stmt else {
            continue;
        };
        let Prefix::Name(name) = call.prefix() else {
            continue;
        };
        if token_text(name) != "ranma" {
            continue;
        }
        let suffixes: Vec<&Suffix> = call.suffixes().collect();
        let [
            Suffix::Index(Index::Dot { name: set, .. }),
            Suffix::Call(Call::AnonymousCall(args)),
        ] = suffixes.as_slice()
        else {
            continue;
        };
        if token_text(set) != "set" {
            continue;
        }
        let table = match &**args {
            FunctionArgs::TableConstructor(t) => t,
            FunctionArgs::Parentheses { arguments, .. } if arguments.len() == 1 => {
                match arguments.iter().next() {
                    Some(Expression::TableConstructor(t)) => t,
                    _ => continue,
                }
            }
            _ => continue,
        };
        let Some(start) = pos_start(name) else {
            continue;
        };
        let before = src[..start].trim_end_matches([' ', '\t', '\n', '\r']);
        let marked = before
            .rsplit('\n')
            .next()
            .is_some_and(|l| l.trim() == MERGE_MARK);
        let mut sites = Vec::new();
        walk(src, table, &[], unit, &mut sites);
        let Some(slot) = slot(src, table, unit) else {
            continue;
        };
        out.push(SetCall {
            sites,
            slot,
            marked,
        });
    }
    Ok(out)
}

/// `init.lua` with every value in `set` merged in: written over the last
/// top-level `ranma.set` field that sets it as a plain value, else added to
/// the merge's block at the end (made the first time).
pub fn edit_init(src: &str, set: &[(String, Value)]) -> Result<String> {
    let unit = indent_unit(src);
    let calls = set_calls(src, &unit)?;
    // (at, end, text): a replacement of at..end, or an insertion when equal.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut pending: Vec<(String, Value)> = Vec::new();
    for (key, value) in set {
        let path: Vec<&str> = key.split('.').collect();
        let last = calls
            .iter()
            .flat_map(|c| &c.sites)
            .rfind(|s| s.path.iter().map(String::as_str).eq(path.iter().copied()));
        match last {
            Some(site) if site.literal => {
                let indent = line_indent(src, site.start);
                edits.push((site.start, site.end, lua_value(value, &indent, &unit)));
            }
            _ => pending.push((key.clone(), value.clone())),
        }
    }

    if !pending.is_empty() {
        match calls.iter().rev().find(|c| c.marked) {
            Some(block) => {
                // Each new key goes into the deepest table of the block that
                // already holds part of its path.
                let mut by_slot: Vec<(Slot, Vec<(String, Value)>)> = Vec::new();
                for (key, value) in &pending {
                    let parts: Vec<&str> = key.split('.').collect();
                    let mut slot = block.slot.clone();
                    let mut depth = 0;
                    for d in (1..parts.len()).rev() {
                        let found = block.sites.iter().find(|s| {
                            s.table.is_some()
                                && s.path
                                    .iter()
                                    .map(String::as_str)
                                    .eq(parts[..d].iter().copied())
                        });
                        if let Some(s) = found {
                            slot = s.table.clone().expect("checked above");
                            depth = d;
                            break;
                        }
                    }
                    let rest = parts[depth..].join(".");
                    match by_slot.iter_mut().find(|(s, _)| s.at == slot.at) {
                        Some((_, v)) => v.push((rest, value.clone())),
                        None => by_slot.push((slot, vec![(rest, value.clone())])),
                    }
                }
                for (slot, pairs) in by_slot {
                    let fields = lua_fields(&nested(&pairs), &slot.indent, &unit);
                    let sep = if slot.needs_sep { "," } else { "" };
                    edits.push((slot.at, slot.at, format!("{sep}\n{}", fields.trim_end())));
                }
            }
            None => {
                let mut text = String::new();
                if !src.is_empty() && !src.ends_with('\n') {
                    text.push('\n');
                }
                if !src.is_empty() {
                    text.push('\n');
                }
                text.push_str(&format!(
                    "{MERGE_MARK}\nranma.set({{\n{}}})\n",
                    lua_fields(&nested(&pending), &unit, &unit)
                ));
                edits.push((src.len(), src.len(), text));
            }
        }
    }

    // From the end back, so each edit's offsets still hold. Two edits never
    // overlap: a replacement is a field's value, an insertion falls after a
    // field's separator or a table's `{`.
    edits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut out = src.to_string();
    for (at, end, text) in edits {
        out.replace_range(at..end, &text);
    }
    full_moon::parse(&out).map_err(|errs| {
        anyhow::anyhow!(
            "the merge came out as invalid Lua (a ranma bug): {}",
            errs.first().map(|e| e.to_string()).unwrap_or_default()
        )
    })?;
    Ok(out)
}

// Editing a theme file ------------------------------------------------------------

/// The outer gap keys of one axis, and the sides that follow it while unset
/// (as `theme::merge` treats them: a layer setting an axis takes back the
/// sides set under it).
const GAP_AXES: [(&str, [&str; 2]); 2] = [
    ("outer_vertical", ["outer_top", "outer_bottom"]),
    ("outer_horizontal", ["outer_left", "outer_right"]),
];

/// A theme file with the saved keys written into it, its comments and order
/// kept.
pub fn edit_theme(src: &str, keys: &[(String, Value)]) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = src.parse().context("parsing it")?;
    for (key, value) in keys {
        let parts: Vec<&str> = key.split('.').collect();
        let (last, tables) = parts.split_last().expect("a key has a name");
        let mut cur: &mut dyn toml_edit::TableLike = doc.as_table_mut();
        for p in tables {
            if cur.get(p).is_none_or(|i| !i.is_table_like()) {
                let mut t = toml_edit::Table::new();
                t.set_implicit(true);
                cur.insert(p, toml_edit::Item::Table(t));
            }
            cur = cur
                .get_mut(p)
                .and_then(|i| i.as_table_like_mut())
                .expect("made a table above");
        }
        let mut new: toml_edit::Value = value
            .to_string()
            .parse()
            .with_context(|| format!("writing {key}"))?;
        // Written over the old value in place, so the key keeps the comment
        // above it and the value the one after it.
        match cur.get_mut(last) {
            Some(item) => {
                if let Some(old) = item.as_value() {
                    *new.decor_mut() = old.decor().clone();
                }
                *item = toml_edit::Item::Value(new);
            }
            None => {
                cur.insert(last, toml_edit::Item::Value(new));
            }
        }
        // An axis written here takes back the sides this file sets, as it
        // would have taken them back from under settings.toml.
        if tables == ["gaps"]
            && let Some((_, sides)) = GAP_AXES.iter().find(|(a, _)| a == last)
        {
            for side in sides {
                let saved = keys.iter().any(|(k, _)| k == &format!("gaps.{side}"));
                if !saved {
                    cur.remove(side);
                }
            }
        }
    }
    Ok(doc.to_string())
}

// Writing ----------------------------------------------------------------------

/// Write `text` to `path`, through a symlink to the file it names: a
/// dotfiles checkout links these files in, and a rename over the link would
/// put a plain file in its place. Written beside the real file and renamed,
/// so a crash leaves the old file or the new one, with the old one's mode.
pub fn write_through(path: &Path, text: &str) -> Result<()> {
    let real = match std::fs::canonicalize(path) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let parent = path.parent().context("a file has a directory")?;
            std::fs::create_dir_all(parent)
                .with_context(|| format!("making {}", parent.display()))?;
            std::fs::canonicalize(parent)?.join(path.file_name().context("a file has a name")?)
        }
        Err(e) => return Err(e).with_context(|| format!("resolving {}", path.display())),
    };
    let name = real
        .file_name()
        .context("a file has a name")?
        .to_string_lossy()
        .into_owned();
    let tmp = real.with_file_name(format!(".{name}.ranma-export"));
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    if let Ok(meta) = std::fs::metadata(&real) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, &real).with_context(|| format!("writing {}", real.display()))
}

/// Carry out a plan. A write that fails puts back the ones made before it.
pub fn apply(plan: &Plan) -> Result<()> {
    for (i, w) in plan.writes.iter().enumerate() {
        if let Err(e) = write_through(&w.path, &w.after) {
            undo(&plan.writes[..i]);
            return Err(e);
        }
    }
    Ok(())
}

/// Put every file a plan wrote back as it was, as far as that can be done.
pub fn undo(writes: &[Write]) {
    for w in writes.iter().rev() {
        let res = match &w.before {
            Some(text) => write_through(&w.path, text),
            None => std::fs::remove_file(&w.path).map_err(anyhow::Error::from),
        };
        if let Err(e) = res {
            crate::journal::error(format!(
                "export_settings: putting back {}: {e:#}",
                w.path.display()
            ));
        }
    }
}

/// [`undo`] for the whole plan.
pub fn rollback(plan: &Plan) {
    undo(&plan.writes);
}

// Checking -------------------------------------------------------------------------

/// Where a configuration loaded after an export says something other than
/// the one before it did: every option's value before (the panel's, else
/// the files') against its value from the files after. `theme` is the one
/// option meant to differ, when the export selected an overlay.
pub fn mismatches(
    before: (&[Opt], &Layers),
    after: (&[Opt], &Layers),
    theme: Option<&str>,
) -> Vec<String> {
    let (opts, b) = before;
    let (after_opts, a) = after;
    let mut out = Vec::new();
    for o in opts {
        let (panel, file) = match o.home {
            Home::Init => (&b.panel_set, &b.file_set),
            Home::Theme => (&b.panel_theme, &b.file_theme),
        };
        let want = crate::options::get(panel, &o.key).or_else(|| crate::options::get(file, &o.key));
        if !after_opts
            .iter()
            .any(|x| x.key == o.key && x.home == o.home)
        {
            out.push(format!("{}: no longer an option", o.key));
            continue;
        }
        let got = crate::options::get(
            match o.home {
                Home::Init => &a.file_set,
                Home::Theme => &a.file_theme,
            },
            &o.key,
        );
        if o.home == Home::Init && o.key == "theme" && theme.is_some() {
            if got.and_then(Value::as_str) != theme {
                out.push(format!(
                    "theme: {} instead of {}",
                    show(got),
                    theme.unwrap_or("")
                ));
            }
            continue;
        }
        if !same(want, got) {
            out.push(format!(
                "{}: {} instead of {}",
                o.key,
                show(got),
                show(want)
            ));
        }
    }
    out
}

/// Equal values, a whole float equal to the integer Lua may read it back as.
fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(Value::Float(f)), Some(Value::Integer(n)))
        | (Some(Value::Integer(n)), Some(Value::Float(f))) => *f == *n as f64,
        (Some(Value::Table(x)), Some(Value::Table(y))) => {
            x.len() == y.len() && x.iter().all(|(k, v)| same(Some(v), y.get(k)))
        }
        (Some(Value::Array(x)), Some(Value::Array(y))) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| same(Some(v), Some(w)))
        }
        (a, b) => a == b,
    }
}

fn show(v: Option<&Value>) -> String {
    v.map_or_else(|| "unset".into(), |v| v.to_string())
}

/// `settings.toml`'s tables without the options exported: what clearing it
/// leaves (what an export could not take).
pub fn without(
    file: &crate::config::PanelFile,
    keys: &[String],
    theme_keys: &[String],
) -> crate::config::PanelFile {
    let mut out = file.clone();
    for k in keys {
        crate::options::remove(&mut out.set, k);
    }
    for k in theme_keys {
        crate::options::remove(&mut out.theme, k);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Value {
        format!("x = {s}")
            .parse::<Table>()
            .unwrap()
            .remove("x")
            .unwrap()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, Value)> {
        list.iter().map(|(k, s)| (k.to_string(), v(s))).collect()
    }

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "ranma-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// What `src` sets, run as ranma would read it (only ranma.set).
    fn sets(src: &str) -> Table {
        read_module(src).unwrap()
    }

    #[test]
    fn strings_keys_and_numbers_read_back_as_lua_writes_them() {
        assert_eq!(lua_string("a\"b\\c\nd\te\u{1}é"), r#""a\"b\\c\nd\te\001é""#);
        assert_eq!(lua_key("sticky"), "sticky");
        assert_eq!(lua_key("_x1"), "_x1");
        assert_eq!(lua_key("end"), r#"["end"]"#);
        assert_eq!(lua_key("a-b"), r#"["a-b"]"#);
        assert_eq!(lua_key("1a"), r#"["1a"]"#);
        assert_eq!(lua_value(&v("1.0"), "", "\t"), "1.0");
        assert_eq!(lua_value(&v("0.3"), "", "\t"), "0.3");
        assert_eq!(lua_value(&v("-4"), "", "\t"), "-4");
        assert_eq!(lua_value(&v("inf"), "", "\t"), "math.huge");
        assert_eq!(lua_value(&v("-inf"), "", "\t"), "-math.huge");
        assert_eq!(lua_value(&v("nan"), "", "\t"), "(0/0)");
        assert_eq!(lua_value(&v("1979-05-27"), "", "\t"), r#""1979-05-27""#);
        assert_eq!(lua_value(&v("[]"), "", "\t"), "{}");
        assert_eq!(lua_value(&v("{}"), "", "\t"), "{}");
        assert_eq!(lua_value(&v("[1, 'a']"), "", "\t"), r#"{ 1, "a" }"#);
        assert_eq!(
            lua_value(&v("{ a = true, b = { c = 1 } }"), "", "\t"),
            "{ a = true, b = { c = 1 } }"
        );
    }

    #[test]
    fn a_wide_table_or_list_breaks_into_lines_one_level_in() {
        let long = "x".repeat(70);
        let t = v(&format!("{{ a = '{long}', b = 1 }}"));
        assert_eq!(
            lua_value(&t, "  ", "  "),
            format!("{{\n    a = \"{long}\",\n    b = 1,\n  }}")
        );
        let l = v(&format!("['{long}', 'y']"));
        assert_eq!(
            lua_value(&l, "", "\t"),
            format!("{{\n\t\"{long}\",\n\t\"y\",\n}}")
        );
    }

    #[test]
    fn every_value_round_trips_through_lua() {
        let t: Table = "s = 'a\"\\\\b\\n'\ni = 3\nf = 2.0\nneg = -0.5\nb = false\nl = [1, 2]\n\
                        [n.deep]\nend = 'kw'\n'x y' = 1\n"
            .parse()
            .unwrap();
        let src = format!("ranma.set({{\n{}}})\n", lua_fields(&t, "\t", "\t"));
        let back = sets(&src);
        assert_eq!(back, t);
    }

    fn layers(panel_set: &str, panel_theme: &str) -> Layers {
        Layers {
            panel_set: panel_set.parse().unwrap(),
            panel_theme: panel_theme.parse().unwrap(),
            ..Layers::default()
        }
    }

    fn opt(key: &str, home: Home) -> Opt {
        Opt {
            key: key.into(),
            group: "general".into(),
            name: key.into(),
            desc: String::new(),
            kind: crate::options::Kind::Text,
            home,
            unset: None,
            plugin: false,
        }
    }

    #[test]
    fn saved_takes_the_options_and_keeps_what_no_option_names() {
        let opts = [
            opt("layout", Home::Init),
            opt("wm_mode.sticky", Home::Init),
            opt("border.style", Home::Theme),
            opt("mouse", Home::Init),
        ];
        let l = layers(
            "layout = 'master'\n[wm_mode]\nsticky = false\n[gone]\nx = 1\n",
            "[border]\nstyle = 'plain'\nnope = 1\n",
        );
        let s = saved(&opts, &l);
        assert_eq!(
            s.set,
            pairs(&[("layout", "'master'"), ("wm_mode.sticky", "false")])
        );
        assert_eq!(s.theme, pairs(&[("border.style", "'plain'")]));
        assert_eq!(
            s.kept,
            vec!["gone.x".to_string(), "theme.border.nope".into()]
        );
        assert_eq!(
            s.keys(),
            vec![
                "layout".to_string(),
                "wm_mode.sticky".into(),
                "border.style".into()
            ]
        );
        assert!(!s.is_empty());
        assert!(Saved::default().is_empty());
    }

    fn saved_of(set: &[(&str, &str)], theme: &[(&str, &str)]) -> Saved {
        Saved {
            set: pairs(set),
            theme: pairs(theme),
            kept: Vec::new(),
        }
    }

    #[test]
    fn files_writes_a_module_and_a_theme_over_the_one_in_use() {
        let dir = tmp();
        let s = saved_of(
            &[
                ("layout", "'master'"),
                ("theme", "'sumi'"),
                ("wm_mode.sticky", "false"),
            ],
            &[("border.style", "'plain'"), ("gaps.inner", "0")],
        );
        let plan = plan_files(&dir, &s, "sumi").unwrap();
        assert_eq!(plan.mode, Mode::Files);
        assert_eq!(plan.theme.as_deref(), Some("sumi-panel"));
        assert_eq!(
            plan.paths(),
            vec![
                dir.join("lua/panel_settings.lua").as_path(),
                dir.join("themes/sumi-panel.toml").as_path()
            ]
        );
        apply(&plan).unwrap();
        let lua = std::fs::read_to_string(dir.join("lua/panel_settings.lua")).unwrap();
        assert!(lua.starts_with(MARK_LUA), "{lua}");
        assert!(lua.contains("require(\"panel_settings\")"));
        let want: Table = "layout = 'master'\ntheme = 'sumi-panel'\n[wm_mode]\nsticky = false\n"
            .parse()
            .unwrap();
        assert_eq!(sets(&lua), want);
        let theme = std::fs::read_to_string(dir.join("themes/sumi-panel.toml")).unwrap();
        assert!(theme.starts_with(MARK_TOML), "{theme}");
        let t: Table = theme.parse().unwrap();
        assert_eq!(t["inherits"].as_str(), Some("sumi"));
        assert_eq!(t["border"]["style"].as_str(), Some("plain"));
        assert_eq!(t["gaps"]["inner"].as_integer(), Some(0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn exporting_again_keeps_what_the_first_export_wrote() {
        let dir = tmp();
        let first = saved_of(&[("layout", "'master'")], &[("border.style", "'plain'")]);
        apply(&plan_files(&dir, &first, "sumi").unwrap()).unwrap();
        // The panel was cleared; the configuration now selects the overlay.
        let second = saved_of(&[("mouse", "'hover'")], &[("gaps.inner", "1")]);
        let plan = plan_files(&dir, &second, "sumi-panel").unwrap();
        assert_eq!(
            plan.theme.as_deref(),
            Some("sumi-panel"),
            "the overlay itself"
        );
        apply(&plan).unwrap();
        let lua = std::fs::read_to_string(dir.join("lua/panel_settings.lua")).unwrap();
        let want: Table = "layout = 'master'\ntheme = 'sumi-panel'\nmouse = 'hover'\n"
            .parse()
            .unwrap();
        assert_eq!(sets(&lua), want);
        let t: Table = std::fs::read_to_string(dir.join("themes/sumi-panel.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(t["inherits"].as_str(), Some("sumi"), "still over sumi");
        assert_eq!(t["border"]["style"].as_str(), Some("plain"));
        assert_eq!(t["gaps"]["inner"].as_integer(), Some(1));
        assert!(!dir.join("themes/sumi-panel-panel.toml").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn files_refuses_files_a_person_wrote_and_an_empty_panel() {
        let dir = tmp();
        let s = saved_of(&[("layout", "'master'")], &[("border.style", "'plain'")]);
        std::fs::create_dir_all(dir.join("lua")).unwrap();
        std::fs::write(dir.join("lua/panel_settings.lua"), "-- mine\n").unwrap();
        let e = plan_files(&dir, &s, "sumi").unwrap_err().to_string();
        assert!(e.contains("not one ranma wrote"), "{e}");
        std::fs::remove_file(dir.join("lua/panel_settings.lua")).unwrap();
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(dir.join("themes/sumi-panel.toml"), "# mine\n").unwrap();
        let e = plan_files(&dir, &s, "sumi").unwrap_err().to_string();
        assert!(e.contains("not one ranma wrote"), "{e}");
        let e = plan_files(&dir, &Saved::default(), "sumi")
            .unwrap_err()
            .to_string();
        assert!(e.contains("saved nothing"), "{e}");
        let e = plan_merge(&dir, &Saved::default(), "sumi", None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("saved nothing"), "{e}");
        // A module of its own that is no longer plain values says so.
        std::fs::write(
            dir.join("lua/panel_settings.lua"),
            format!("{MARK_LUA}\nranma.set(os.exit())\n"),
        )
        .unwrap();
        let e = format!(
            "{:#}",
            plan_files(&dir, &saved_of(&[("a", "1")], &[]), "sumi").unwrap_err()
        );
        assert!(e.contains("reading back"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const INIT: &str = r#"-- my config
ranma.set({
  theme = "sekai", -- the colours
  mouse = "hover",
  shell = os.getenv("SHELL"),
  wm_mode = { sticky = true },
})

local function later()
  ranma.set({ layout = "dwindle" })
end

ranma.set { bar_extras = { ignore_player = "mpv" } }
"#;

    #[test]
    fn merge_writes_over_plain_values_where_they_are() {
        let out = edit_init(
            INIT,
            &pairs(&[
                ("theme", "'sumi2'"),
                ("wm_mode.sticky", "false"),
                ("bar_extras.ignore_player", "'vlc'"),
            ]),
        )
        .unwrap();
        assert_eq!(
            out,
            INIT.replace("\"sekai\"", "\"sumi2\"")
                .replace("sticky = true", "sticky = false")
                .replace("\"mpv\"", "\"vlc\""),
            "comments, layout and the rest kept"
        );
    }

    #[test]
    fn merge_appends_what_no_plain_top_level_value_sets() {
        let out = edit_init(
            INIT,
            &pairs(&[
                ("shell", "'zsh'"),
                ("layout", "'master'"),
                ("wm_mode.hint_at", "'top_right'"),
            ]),
        )
        .unwrap();
        assert!(out.starts_with(INIT), "nothing above changes:\n{out}");
        assert_eq!(
            &out[INIT.len()..],
            format!(
                "\n{MERGE_MARK}\nranma.set({{\n  layout = \"master\",\n  shell = \"zsh\",\n  \
                 wm_mode = {{ hint_at = \"top_right\" }},\n}})\n"
            ),
            "the code in shell and the set inside a function are left alone"
        );
    }

    #[test]
    fn a_second_merge_adds_to_its_own_block() {
        let once = edit_init(
            INIT,
            &pairs(&[("layout", "'master'"), ("hours.url", "'x'")]),
        )
        .unwrap();
        let twice = edit_init(
            &once,
            &pairs(&[
                ("layout", "'manual'"),
                ("hours.default", "'work'"),
                ("restore", "'off'"),
            ]),
        )
        .unwrap();
        assert_eq!(twice.matches(MERGE_MARK).count(), 1, "{twice}");
        let block = &twice[twice.find(MERGE_MARK).unwrap()..];
        assert_eq!(
            block,
            format!(
                "{MERGE_MARK}\nranma.set({{\n  hours = {{ url = \"x\",\n  default = \"work\", }},\n  \
                 layout = \"manual\",\n  restore = \"off\",\n}})\n"
            )
        );
        assert_eq!(
            sets(block),
            "hours = { url = 'x', default = 'work' }\nlayout = 'manual'\nrestore = 'off'\n"
                .parse::<Table>()
                .unwrap()
        );
    }

    #[test]
    fn a_table_without_a_trailing_separator_gets_one() {
        let src = format!("{MERGE_MARK}\nranma.set({{\n\ta = 1\n}})\n");
        let out = edit_init(&src, &pairs(&[("b", "2")])).unwrap();
        assert_eq!(
            out,
            format!("{MERGE_MARK}\nranma.set({{\n\ta = 1,\n\tb = 2,\n}})\n")
        );
        let empty = format!("{MERGE_MARK}\nranma.set {{}}\n");
        let out = edit_init(&empty, &pairs(&[("b", "2")])).unwrap();
        assert_eq!(sets(&out), "b = 2".parse::<Table>().unwrap());
    }

    #[test]
    fn merge_into_no_init_lua_makes_one_and_refuses_broken_lua() {
        let out = edit_init("", &pairs(&[("layout", "'master'")])).unwrap();
        assert_eq!(
            out,
            format!("{MERGE_MARK}\nranma.set({{\n\tlayout = \"master\",\n}})\n")
        );
        let out = edit_init("x = 1", &pairs(&[("layout", "'master'")])).unwrap();
        assert!(out.starts_with("x = 1\n\n"), "{out}");
        let e = edit_init("ranma.set({", &pairs(&[("a", "1")]))
            .unwrap_err()
            .to_string();
        assert!(e.contains("not valid Lua"), "{e}");
    }

    #[test]
    fn keys_in_brackets_and_odd_calls() {
        let src = "ranma.set({ [\"layout\"] = \"dwindle\", [k] = 1, [\"a\\\"\"] = 2 })\n\
                   ranma.get(\"x\")\nother.set({ layout = 1 })\nranma.set(t)\nranma.set({}, {})\n\
                   ranma:set({ layout = 2 })\n";
        let out = edit_init(src, &pairs(&[("layout", "'master'")])).unwrap();
        assert!(
            out.starts_with("ranma.set({ [\"layout\"] = \"master\""),
            "{out}"
        );
        assert_eq!(out.matches(MERGE_MARK).count(), 0);
    }

    #[test]
    fn indent_follows_the_file() {
        assert_eq!(indent_unit("a\n    b\n  c\n"), "  ");
        assert_eq!(indent_unit("a\n\tb\n"), "\t");
        assert_eq!(indent_unit("a\n"), "\t");
        assert_eq!(line_indent("x\n\t  y", 6), "\t  ");
    }

    const THEME: &str = "# my theme\ninherits = \"kanna\"\n\n[border]\n# the frame\nstyle = \"rounded\" # soft\n\n[gaps]\ninner = 1\nouter_top = 2\nouter_bottom = 3\n";

    #[test]
    fn merge_edits_a_theme_file_keeping_its_comments() {
        let out = edit_theme(
            THEME,
            &pairs(&[
                ("border.style", "'plain'"),
                ("gaps.outer_vertical", "0"),
                ("gaps.outer_bottom", "1"),
                ("bar.position", "'bottom'"),
                ("colors.bar_fg", "'#ffffff'"),
            ]),
        )
        .unwrap();
        assert!(
            out.contains("# the frame\nstyle = \"plain\" # soft\n"),
            "{out}"
        );
        assert!(out.starts_with("# my theme\ninherits = \"kanna\""), "{out}");
        let t: Table = out.parse().unwrap();
        assert_eq!(t["gaps"]["outer_vertical"].as_integer(), Some(0));
        assert!(
            t["gaps"].get("outer_top").is_none(),
            "the axis takes its side back"
        );
        assert_eq!(
            t["gaps"]["outer_bottom"].as_integer(),
            Some(1),
            "saved, so kept"
        );
        assert_eq!(t["bar"]["position"].as_str(), Some("bottom"));
        assert_eq!(t["colors"]["bar_fg"].as_str(), Some("#ffffff"));
        assert!(edit_theme("[x", &[]).is_err());
    }

    #[test]
    fn merge_plans_init_and_theme_or_an_overlay_for_a_built_in_theme() {
        let dir = tmp();
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(dir.join("init.lua"), INIT).unwrap();
        std::fs::write(dir.join("themes/sumi.toml"), THEME).unwrap();
        let s = saved_of(&[("layout", "'master'")], &[("border.style", "'plain'")]);
        let file = dir.join("themes/sumi.toml");
        let plan = plan_merge(&dir, &s, "sumi", Some(&file)).unwrap();
        assert_eq!(plan.theme, None);
        assert_eq!(
            plan.paths(),
            vec![dir.join("init.lua").as_path(), file.as_path()]
        );
        assert!(plan.writes[1].after.contains("style = \"plain\" # soft"));

        let plan = plan_merge(&dir, &s, "default", None).unwrap();
        assert_eq!(plan.theme.as_deref(), Some("default-panel"));
        assert_eq!(
            plan.paths(),
            vec![
                dir.join("init.lua").as_path(),
                dir.join("themes/default-panel.toml").as_path()
            ]
        );
        assert!(plan.writes[0].after.contains("theme = \"default-panel\""));

        // Only theme keys, on an overlay of its own: no init.lua edit but the
        // theme it selects, which it already does.
        apply(&plan).unwrap();
        let only = saved_of(&[], &[("gaps.inner", "3")]);
        let over = dir.join("themes/default-panel.toml");
        let plan = plan_merge(&dir, &only, "default-panel", Some(&over)).unwrap();
        assert_eq!(plan.theme.as_deref(), Some("default-panel"));
        assert_eq!(plan.paths().len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn writes_go_through_symlinks_and_undo_puts_everything_back() {
        let dir = tmp();
        let dots = dir.join("dots");
        std::fs::create_dir_all(&dots).unwrap();
        std::fs::write(dots.join("init.lua"), "-- old\n").unwrap();
        let conf = dir.join("conf");
        std::fs::create_dir_all(&conf).unwrap();
        std::os::unix::fs::symlink(dots.join("init.lua"), conf.join("init.lua")).unwrap();
        let s = saved_of(&[("layout", "'master'")], &[("gaps.inner", "0")]);
        let plan = plan_merge(&conf, &s, "default", None).unwrap();
        apply(&plan).unwrap();
        assert!(
            std::fs::symlink_metadata(conf.join("init.lua"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link stays a link"
        );
        assert!(
            std::fs::read_to_string(dots.join("init.lua"))
                .unwrap()
                .contains("layout")
        );
        assert!(conf.join("themes/default-panel.toml").is_file());
        rollback(&plan);
        assert_eq!(
            std::fs::read_to_string(dots.join("init.lua")).unwrap(),
            "-- old\n"
        );
        assert!(
            !conf.join("themes/default-panel.toml").exists(),
            "made, so removed"
        );
        assert!(
            std::fs::symlink_metadata(conf.join("init.lua"))
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // A write that fails puts back the ones before it.
        let bad = Plan {
            mode: Mode::Merge,
            writes: vec![
                Write {
                    path: dots.join("init.lua"),
                    before: Some("-- old\n".into()),
                    after: "-- new\n".into(),
                },
                Write {
                    path: dots.join("init.lua").join("not-a-dir"),
                    before: None,
                    after: String::new(),
                },
            ],
            keys: Vec::new(),
            theme: None,
        };
        assert!(apply(&bad).is_err());
        assert_eq!(
            std::fs::read_to_string(dots.join("init.lua")).unwrap(),
            "-- old\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mismatches_name_what_did_not_come_out_the_same() {
        let opts = vec![
            opt("layout", Home::Init),
            opt("mouse", Home::Init),
            opt("theme", Home::Init),
            opt("gaps.inner", Home::Theme),
            opt("hint", Home::Init),
        ];
        let before = Layers {
            file_set: "layout = 'dwindle'\nmouse = 'hover'\ntheme = 'sumi'\nhint = 1"
                .parse()
                .unwrap(),
            panel_set: "layout = 'master'".parse().unwrap(),
            file_theme: "[gaps]\ninner = 1".parse().unwrap(),
            panel_theme: "[gaps]\ninner = 0".parse().unwrap(),
            ..Layers::default()
        };
        let good = Layers {
            file_set: "layout = 'master'\nmouse = 'hover'\ntheme = 'sumi-panel'\nhint = 1.0"
                .parse()
                .unwrap(),
            file_theme: "[gaps]\ninner = 0".parse().unwrap(),
            ..Layers::default()
        };
        assert!(mismatches((&opts, &before), (&opts, &good), Some("sumi-panel")).is_empty());
        let bad = Layers {
            file_set: "layout = 'dwindle'\nmouse = 'click'\ntheme = 'sumi'"
                .parse()
                .unwrap(),
            ..Layers::default()
        };
        let fewer: Vec<Opt> = opts[..4].to_vec();
        assert_eq!(
            mismatches((&opts, &before), (&fewer, &bad), Some("sumi-panel")),
            vec![
                "layout: \"dwindle\" instead of \"master\"".to_string(),
                "mouse: \"click\" instead of \"hover\"".into(),
                "theme: \"sumi\" instead of sumi-panel".into(),
                "gaps.inner: unset instead of 0".into(),
                "hint: no longer an option".into(),
            ]
        );
        assert!(same(Some(&v("[1, {a = 2}]")), Some(&v("[1.0, {a = 2.0}]"))));
        assert!(!same(Some(&v("{a = 1}")), Some(&v("{a = 1, b = 2}"))));
        assert!(!same(Some(&v("[1]")), Some(&v("[1, 2]"))));
    }

    #[test]
    fn clearing_leaves_what_was_not_exported() {
        let f = crate::config::PanelFile {
            set: "layout = 'master'\n[gone]\nx = 1".parse().unwrap(),
            theme: "[gaps]\ninner = 0\nouter = 1".parse().unwrap(),
        };
        let left = without(&f, &["layout".into()], &["gaps.inner".into()]);
        assert_eq!(left.set, "[gone]\nx = 1".parse::<Table>().unwrap());
        assert_eq!(left.theme, "[gaps]\nouter = 1".parse::<Table>().unwrap());
        assert_eq!(
            Mode::NAMES.map(|(n, m)| (n, m.name())),
            [("files", "files"), ("merge", "merge")]
        );
    }
}
