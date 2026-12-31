//! The pickers ranma opens: the pane switcher, the session switcher, the server
//! switcher, the rename prompt, and the palette (help, every bind runnable, and
//! every action).

use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};

use super::{App, SCRATCHPAD};
use crate::keys::Chord;
use crate::layout::Rect;
use crate::picker::{ArgValue, Item, Kind, Outcome, PaletteMode, Picker, Target};

/// Where the picker is drawn, shared by the renderer and mouse hit-testing.
#[derive(Debug, Clone, Copy)]
pub struct PickerLayout {
    pub outer: Rect,
    pub query: Rect,
    pub list: Rect,
    /// Index of the first visible item (the list scrolls to keep the selection).
    pub offset: usize,
}

impl App {
    pub fn picker(&self) -> Option<&Picker> {
        self.picker.as_ref()
    }

    pub fn picker_layout(&self) -> Option<PickerLayout> {
        let (spec, placed) = self.picker_placed()?;
        let (outer, query, list) = super::pickerspec::rects(&placed);
        Some(PickerLayout {
            outer,
            query,
            list,
            offset: spec.offset,
        })
    }

    pub(super) fn open_pane_switcher(&mut self) {
        let mut items = Vec::new();
        let sessions = self.session_count() > 1;
        let focused = self.focused();
        // The shown session first, then the others: the pane you want is usually
        // close by.
        let mut order: Vec<usize> = vec![self.active_session];
        order.extend((0..self.sessions.len()).filter(|i| *i != self.active_session));
        for si in order {
            let map = if si == self.active_session {
                &self.workspaces
            } else {
                &self.sessions[si].workspaces
            };
            for (n, ws) in map {
                for id in ws.panes() {
                    let title = self.pane_title(id);
                    let place = if sessions {
                        format!("{} · {n}", self.sessions[si].name)
                    } else {
                        format!("workspace {n}")
                    };
                    items.push(Item {
                        label: title,
                        detail: place,
                        target: Target::Pane(id),
                        current: Some(id) == focused,
                    });
                }
            }
        }
        for id in self.scratch.panes() {
            items.push(Item {
                label: self.pane_title(id),
                detail: "scratchpad".into(),
                target: Target::Pane(id),
                current: Some(id) == focused,
            });
        }
        self.picker = Some(Picker::new(Kind::Panes, "panes", items));
        self.dirty = true;
    }

    fn session_items(&self) -> Vec<Item> {
        self.session_list()
            .into_iter()
            .map(|(i, name, panes, shown)| Item {
                label: name,
                detail: format!(
                    "{panes} pane{}{}",
                    if panes == 1 { "" } else { "s" },
                    if shown { " · current" } else { "" }
                ),
                target: Target::Session(i),
                current: shown,
            })
            .collect()
    }

    pub(super) fn open_session_switcher(&mut self) {
        let mut p = Picker::new(
            Kind::Sessions,
            "sessions  (type a new name to create · ctrl+r renames)",
            self.session_items(),
        );
        p.select_current();
        self.picker = Some(p);
        self.dirty = true;
    }

    /// Choose where the current workspace goes. It starts on the first session
    /// that is not this one: staying put is never what the key was pressed for.
    pub(super) fn open_move_workspace(&mut self) {
        if let Err(e) = self.movable_workspace() {
            self.status = Some(e);
            return;
        }
        let mut p = Picker::new(
            Kind::MoveWorkspace,
            format!(
                "send workspace {} to  (type a new name to create)",
                self.current
            ),
            self.session_items(),
        );
        p.selected = p.visible().iter().position(|it| !it.current).unwrap_or(0);
        self.picker = Some(p);
        self.dirty = true;
    }

    pub(super) fn open_rename_prompt(&mut self, i: usize) {
        let name = self.sessions[i].name.clone();
        self.picker = Some(Picker::prompt(
            Kind::RenameSession(i),
            format!("rename session {name}"),
            &name,
        ));
        self.dirty = true;
    }

    pub(super) fn open_rename_workspace(&mut self) {
        let n = self.current;
        let name = self
            .workspaces
            .get(&n)
            .and_then(|w| w.name.clone())
            .unwrap_or_default();
        self.picker = Some(Picker::prompt(
            Kind::RenameWorkspace(n),
            format!("name workspace {n}  (empty clears)"),
            &name,
        ));
        self.dirty = true;
    }

    pub(super) fn open_rename_pane(&mut self) {
        let Some(id) = self.focused() else {
            return;
        };
        let current = self
            .panes
            .get(&id)
            .map(|p| p.label().to_string())
            .unwrap_or_default();
        self.picker = Some(Picker::prompt(
            Kind::RenamePane(id),
            "name this pane  (empty goes back to its title)",
            &current,
        ));
        self.dirty = true;
    }

    /// Ask every server how it is, off the UI thread: one of them may be slow
    /// to answer, and this server's own answer comes from this very loop. The
    /// switcher opens when the list arrives (`AppEvent::Servers`).
    pub(super) fn list_servers(&mut self) {
        let tx = self.tx.clone();
        let _ = std::thread::Builder::new()
            .name("servers".into())
            .spawn(move || {
                let _ = tx.send(crate::pane::AppEvent::Servers(crate::client::servers()));
            });
    }

    pub(super) fn open_server_switcher(&mut self, list: Vec<crate::proto::Status>) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let items = server_items(
            &list,
            crate::ipc::socket_path(),
            self.client_inside.as_deref(),
            now,
        );
        let mut p = Picker::new(
            Kind::Servers,
            "servers  (Enter moves this terminal there · ctrl+x kills)",
            items,
        );
        p.select_current();
        self.picker = Some(p);
        self.dirty = true;
    }

    /// Enter on a server: this one is a no-op, the one this terminal runs
    /// inside is refused, any other is where the client goes.
    fn pick_server(&mut self, name: String) {
        let sock = crate::ipc::server_socket(&name);
        if crate::ipc::socket_path() == Some(sock.as_path()) {
            return;
        }
        self.switch_requested = Some(name);
    }

    fn confirm_kill(&mut self, name: String) {
        if crate::ipc::socket_path() == Some(crate::ipc::server_socket(&name).as_path()) {
            self.status = Some(format!(
                "server {name} is this one: quit (leader Delete) ends it"
            ));
            return;
        }
        self.picker = Some(Picker::question(
            Kind::ConfirmKill(name.clone()),
            "kill server",
            format!(
                "Kill server {name}, closing every shell in it?   y or Enter kills · any other key cancels"
            ),
        ));
        self.dirty = true;
    }

    /// `ranma kill NAME`, from inside: the other server quits on its own loop,
    /// so this one only sends the word.
    fn kill_server(&mut self, name: String) {
        let tx = self.tx.clone();
        let _ = std::thread::Builder::new()
            .name("kill-server".into())
            .spawn(move || {
                let (text, level) = match crate::client::kill(&name) {
                    Ok(()) => (format!("server {name} quit"), crate::toast::Level::Normal),
                    Err(e) => (
                        format!("could not kill server {name}: {e}"),
                        crate::toast::Level::Urgent,
                    ),
                };
                let _ = tx.send(crate::pane::AppEvent::Toast {
                    text,
                    level,
                    timeout: None,
                });
            });
    }

    pub(super) fn confirm_quit(&mut self) {
        let n = self.panes.len();
        let s = self.session_count();
        let what = match (n, s) {
            (1, _) => "the last pane".to_string(),
            (n, 1) => format!("{n} panes"),
            (n, s) => format!("{n} panes in {s} sessions"),
        };
        self.picker = Some(Picker::question(
            Kind::ConfirmQuit,
            "quit ranma",
            format!("Close {what}?   y or Enter quits · any other key cancels"),
        ));
        self.dirty = true;
    }

    pub(super) fn rename_workspace(&mut self, n: u8, name: &str) {
        let name = name.trim();
        let Some(ws) = self.workspaces.get_mut(&n) else {
            return;
        };
        let previous = ws.name.clone();
        ws.name = (!name.is_empty()).then(|| name.to_string());
        let now = ws.name.clone();
        self.dirty = true;
        if now != previous {
            self.emit(crate::config::Event::WorkspaceRename, |t| {
                t.set("workspace", n)?;
                t.set("name", now)?;
                t.set("previous", previous)
            });
        }
    }

    pub(super) fn rename_pane(&mut self, id: crate::layout::PaneId, name: &str) {
        let name = name.trim();
        if let Some(p) = self.panes.get_mut(&id) {
            p.name = (!name.is_empty()).then(|| name.to_string());
        }
        self.dirty = true;
    }

    /// Help (`?`) and the command palette (`:`) are one picker: both lists are
    /// in it, and the query's prefix says which one shows.
    pub(super) fn open_palette(&mut self, mode: PaletteMode) {
        let mut items = self.help_items();
        items.extend(self.command_items());
        let completions = self.user_completions();
        let mut p = Picker::palette(items, mode);
        p.user_commands = completions;
        p.arg_values = self.arg_values();
        self.picker = Some(p);
        self.dirty = true;
    }

    /// What each built-in action's argument can be now, for the palette to
    /// offer as it is typed: what ranma has (its profiles, toolbars,
    /// sessions, workspaces, layouts, modes, modules and servers) first,
    /// then the words its catalogue hint names (`next`, `none`, `on`).
    pub(super) fn arg_values(&self) -> Vec<(String, Vec<ArgValue>)> {
        let named = |names: Vec<String>, current: Option<&str>| -> Vec<ArgValue> {
            names
                .into_iter()
                .map(|n| ArgValue {
                    current: current == Some(n.as_str()),
                    ..ArgValue::new(n)
                })
                .collect()
        };
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        let profiles = named(
            sorted(self.config.profiles.keys().cloned().collect()),
            self.config.profile.as_deref(),
        );
        let toolbars: Vec<ArgValue> = self
            .config
            .toolbars
            .iter()
            .map(|(n, _)| ArgValue {
                detail: if self.config.toolbars_shown.contains(n) {
                    "shown".into()
                } else {
                    String::new()
                },
                ..ArgValue::new(n.clone())
            })
            .collect();
        let sessions: Vec<ArgValue> = self
            .session_list()
            .into_iter()
            .map(|(_, name, panes, shown)| ArgValue {
                text: name,
                detail: format!("{panes} pane{}", if panes == 1 { "" } else { "s" }),
                current: shown,
            })
            .collect();
        let workspaces: Vec<ArgValue> = self
            .workspace_list()
            .into_iter()
            .filter(|(n, ..)| *n != SCRATCHPAD)
            .map(|(n, current, _, _, _, name)| ArgValue {
                text: n.to_string(),
                detail: name.unwrap_or_default(),
                current,
            })
            .collect();
        let layouts = named(self.layout_list(), None);
        let modes = named(sorted(self.config.modes.keys().cloned().collect()), None);
        let modules = named(sorted(self.config.modules.keys().cloned().collect()), None);
        // The servers by their sockets' names: asking each how it is would
        // wait on every one of them, and the switcher is where that is shown.
        let here = crate::ipc::socket_path();
        let here = here.and_then(|p| p.file_stem()).and_then(|s| s.to_str());
        let servers = named(
            sorted(
                std::fs::read_dir(crate::ipc::server_dir())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        (p.extension()? == "sock")
                            .then(|| p.file_stem()?.to_str().map(String::from))
                            .flatten()
                    })
                    .collect(),
            ),
            here,
        );
        crate::action::CATALOGUE
            .iter()
            .filter_map(|(name, hint)| {
                let mut values: Vec<ArgValue> = match *name {
                    "profile" => profiles.clone(),
                    "toolbar" => toolbars.clone(),
                    "session" | "move_workspace_to_session" => sessions.clone(),
                    "workspace"
                    | "move_to_workspace"
                    | "move_to_workspace_silent"
                    | "swap_workspace"
                    | "merge_workspace"
                    | "close_workspace"
                    | "unname_workspace"
                    | "hide_workspace"
                    | "show_workspace" => workspaces.clone(),
                    "load_layout" => layouts.clone(),
                    "mode" => modes.clone(),
                    "module_click" => modules.clone(),
                    "attach" => servers.clone(),
                    _ => Vec::new(),
                };
                let groups = crate::action::hint_choices(hint);
                // A second argument's words go after each first one: `toolbar
                // touch on`, under `toolbar touch`.
                if let Some(second) = groups.get(1).filter(|g| !g.is_empty()) {
                    values = values
                        .into_iter()
                        .flat_map(|v| {
                            let more: Vec<ArgValue> = second
                                .iter()
                                .map(|w| ArgValue::new(format!("{} {w}", v.text)))
                                .collect();
                            std::iter::once(v).chain(more)
                        })
                        .collect();
                }
                if let Some(first) = groups.first() {
                    values.extend(first.iter().map(|w| ArgValue::new(*w)));
                }
                (!values.is_empty()).then(|| (name.to_string(), values))
            })
            .collect()
    }

    /// Each user command's name with what its `complete` offers now: a list
    /// as given, or what its function returns (called once, as the palette
    /// opens).
    fn user_completions(&mut self) -> Vec<(String, Vec<String>)> {
        let specs: Vec<(String, Option<std::rc::Rc<mlua::RegistryKey>>)> = self
            .config
            .commands
            .iter()
            .map(|(n, c)| (n.clone(), c.complete.clone()))
            .collect();
        specs
            .into_iter()
            .map(|(name, complete)| {
                let values = complete
                    .and_then(|key| {
                        let v = self.config.lua.registry_value::<mlua::Value>(&key).ok()?;
                        match v {
                            mlua::Value::Function(f) => {
                                self.call_lua(|_| f.call::<Vec<String>>(()))
                            }
                            mlua::Value::Table(t) => t
                                .sequence_values::<String>()
                                .collect::<mlua::Result<Vec<_>>>()
                                .ok(),
                            _ => None,
                        }
                    })
                    .unwrap_or_default();
                (name, values)
            })
            .collect()
    }

    /// Every action in the catalogue, with its key when one runs it exactly,
    /// and the user's commands with what they say they do.
    fn command_items(&self) -> Vec<Item> {
        let keys = self.bound_keys();
        let user = self.config.commands.iter().map(|(name, c)| {
            let args = c.args.as_deref().unwrap_or("");
            Item {
                label: if args.is_empty() {
                    name.clone()
                } else {
                    format!("{name} {args}")
                },
                detail: c.desc.clone().unwrap_or_default(),
                target: Target::Action {
                    name: name.clone(),
                    needs_arg: crate::action::needs_arg(args),
                },
                current: false,
            }
        });
        crate::action::CATALOGUE
            .iter()
            .map(|(name, hint)| Item {
                label: if hint.is_empty() {
                    name.to_string()
                } else {
                    format!("{name} {hint}")
                },
                detail: keys.get(*name).cloned().unwrap_or_default(),
                target: Target::Action {
                    name: name.to_string(),
                    needs_arg: crate::action::needs_arg(hint),
                },
                current: false,
            })
            .chain(user)
            .collect()
    }

    /// The key each bound action is on, as `leader t` or `alt+left`, by the
    /// action as written (`toggle_floating`, `workspace 3`).
    fn bound_keys(&self) -> std::collections::HashMap<String, String> {
        let leader = self.config.settings.leader;
        let mut keys: std::collections::HashMap<String, String> = Default::default();
        for (global, table) in [
            (false, &self.config.binds),
            (true, &self.config.global_binds),
        ] {
            for (chord, bind) in table {
                if let crate::config::BindAction::Builtin(a) = &bind.action {
                    let k = if global {
                        chord.to_string()
                    } else {
                        format!("{leader} {chord}")
                    };
                    // One key is enough to say it is bound; the shortest reads best.
                    keys.entry(a.to_string())
                        .and_modify(|e| {
                            if k.len() < e.len() {
                                e.clone_from(&k)
                            }
                        })
                        .or_insert(k);
                }
            }
        }
        keys
    }

    /// `workspace_switcher`: the shown session's workspaces, the current one
    /// marked, each with its pane count; a name no workspace has opens one.
    pub(super) fn open_workspace_switcher(&mut self) {
        let count = |n: usize| {
            if n == 1 {
                "1 pane".to_string()
            } else {
                format!("{n} panes")
            }
        };
        let mut items: Vec<Item> = self
            .workspace_list()
            .into_iter()
            .map(|(n, current, _, _, _, name)| Item {
                label: match name {
                    Some(name) => format!("{n}:{name}"),
                    None => n.to_string(),
                },
                detail: count(self.workspaces.get(&n).map_or(0, |w| w.len())),
                target: Target::Workspace(n),
                current: current && !self.scratch_shown,
            })
            .collect();
        if !self.scratch.is_empty() {
            items.push(Item {
                label: "S scratchpad".into(),
                detail: count(self.scratch.len()),
                target: Target::Workspace(crate::app::SCRATCHPAD),
                current: self.scratch_shown,
            });
        }
        let mut p = Picker::new(Kind::Workspaces, "workspaces", items);
        p.select_current();
        self.picker = Some(p);
        self.dirty = true;
    }

    /// The right-click menu of a pane, at the pointer: what can be done to it,
    /// with the key that does it. It focuses the pane first, so every entry is
    /// the ordinary action on the focused pane.
    pub(super) fn open_pane_menu(&mut self, id: crate::layout::PaneId, x: u16, y: u16) {
        if !self.active().contains(id) {
            return;
        }
        if self.focused() != Some(id) {
            self.focus(id);
            self.relayout();
        }
        let ws = self.active();
        let floating = ws.is_floating(id);
        let grouped = ws.tree.is_grouped(id);
        let synced = self.is_synced(id);
        let mut entries: Vec<(&str, &str)> = vec![
            (if floating { "Tile" } else { "Float" }, "toggle_floating"),
            ("Fullscreen", "fullscreen"),
        ];
        if !floating && !self.scratch_shown {
            entries.push((if grouped { "Ungroup" } else { "Group" }, "toggle_group"));
            entries.push(("Swap with master", "swap_master"));
        }
        entries.extend([
            (
                if synced {
                    "Stop synced input"
                } else {
                    "Synced input"
                },
                "sync_toggle",
            ),
            ("Links on screen", "hints"),
            ("Copy mode", "copy_mode"),
            ("Rename", "rename_pane"),
            ("Move to an empty workspace", "move_to_workspace empty"),
            ("Move to the scratchpad", "move_to_scratchpad"),
            ("Close", "close_pane"),
        ]);
        if self.scratch_shown {
            entries.retain(|(_, a)| *a != "move_to_scratchpad");
        }
        let title = self.pane_title(id);
        self.open_menu(title, &entries, x, y);
    }

    /// The right-click menu of a workspace chip in the bar, at the pointer. As
    /// the pane menu focuses its pane, this one goes to its workspace first, so
    /// every entry is the ordinary action on the current workspace.
    pub(super) fn open_workspace_menu(&mut self, n: u8, x: u16, y: u16) {
        if n != self.current || self.scratch_shown {
            self.run_action(crate::action::Action::Workspace(
                crate::action::WorkspaceTarget::Index(n),
            ));
        }
        let mut entries: Vec<(&str, &str)> =
            vec![("New pane", "new_pane"), ("Rename", "rename_workspace")];
        let occupied = self.workspaces.get(&n).is_some_and(|w| !w.is_empty());
        if occupied {
            entries.push(("Equalize", "equalize"));
        }
        if self.movable_workspace().is_ok() {
            entries.push(("Send to another session", "move_workspace_to_session"));
        }
        entries.push(("All workspaces", "workspace_switcher"));
        let title = match self.workspaces.get(&n).and_then(|w| w.name.as_deref()) {
            Some(name) => format!("workspace {n}:{name}"),
            None => format!("workspace {n}"),
        };
        self.open_menu(title, &entries, x, y);
    }

    /// A menu at the pointer of `(label, action)` entries, each shown with the
    /// key bound to its action, so the menu also teaches the keys.
    fn open_menu(&mut self, title: String, entries: &[(&str, &str)], x: u16, y: u16) {
        let keys = self.bound_keys();
        let items = entries
            .iter()
            .map(|(label, action)| Item {
                label: label.to_string(),
                detail: keys.get(*action).cloned().unwrap_or_default(),
                target: Target::Run(action.to_string()),
                current: false,
            })
            .collect();
        self.picker = Some(Picker::new(Kind::Menu, title, items));
        self.menu_at = Some((x, y));
        self.dirty = true;
    }

    fn help_items(&self) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        let leader = self.config.settings.leader;
        for (global, table) in [
            (false, &self.config.binds),
            (true, &self.config.global_binds),
        ] {
            // Every key, those inside folders too (`ctrl+b g s`).
            let mut todo: Vec<(Vec<Chord>, &crate::config::Bind)> =
                table.iter().map(|(c, b)| (vec![*c], b)).collect();
            while let Some((path, bind)) = todo.pop() {
                let spelled: Vec<String> = path.iter().map(Chord::to_string).collect();
                let keys = if global {
                    spelled.join(" ")
                } else {
                    format!("{leader} {}", spelled.join(" "))
                };
                // A Lua bind has no action text to show, and a folder only its
                // name; a `desc` says what a bind does, as in the which-key hint.
                let what = match (&bind.action, &bind.desc) {
                    (crate::config::BindAction::Folder(f), _) => {
                        for (c, b) in &f.binds {
                            let mut inner = path.clone();
                            inner.push(*c);
                            todo.push((inner, b));
                        }
                        format!("+{}", f.name)
                    }
                    (_, Some(d)) => d.clone(),
                    _ => bind.label.clone(),
                };
                items.push(Item {
                    label: format!("{keys:<22} {what}"),
                    detail: if global {
                        "global".into()
                    } else {
                        String::new()
                    },
                    target: Target::Bind(path, global),
                    current: false,
                });
            }
        }
        // Grouped by what they do, which is how you look for one: every "focus"
        // together, every "workspace" together.
        items.sort_by(|a, b| {
            let action = |i: &Item| i.label[22.min(i.label.len())..].to_string();
            action(a).cmp(&action(b)).then(a.label.cmp(&b.label))
        });
        items
    }

    fn pane_title(&self, id: crate::layout::PaneId) -> String {
        self.panes
            .get(&id)
            .map(|p| p.label().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("pane {id}"))
    }

    pub(super) fn picker_key(&mut self, key: &KeyEvent) {
        let page = self.picker_layout().map_or(0, |l| l.list.h as usize);
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        p.page = page;
        let before = (p.selected, p.query.clone());
        let outcome = p.key(key);
        p.touched = true;
        let moved = before != (p.selected, p.query.clone());
        self.dirty = true;
        self.picker_outcome(outcome);
        if moved {
            self.preview_theme();
        }
    }

    pub(super) fn picker_paste(&mut self, text: &str) {
        if let Some(p) = self.picker.as_mut() {
            p.paste(text);
            self.dirty = true;
        }
    }

    /// Clicks pick an item; a click outside closes the picker; the wheel moves;
    /// the pointer over a row selects it, as a desktop menu's hover does.
    pub(super) fn picker_mouse(&mut self, m: MouseEvent) {
        if let Some(l) = self.sheet_layout() {
            return self.sheet_mouse(m, &l);
        }
        let Some(l) = self.picker_layout() else {
            return;
        };
        let (x, y) = (m.column, m.row);
        match m.kind {
            // A click is Enter on that row, so it does what Enter would: an action
            // that needs an argument completes rather than runs.
            MouseEventKind::Down(_) if l.list.contains(x, y) => {
                let i = l.offset + (y - l.list.y) as usize;
                let Some(p) = self.picker.as_mut() else {
                    return;
                };
                if i < p.visible().len() {
                    p.selected = i;
                    let enter = KeyEvent::new(
                        crossterm::event::KeyCode::Enter,
                        crossterm::event::KeyModifiers::NONE,
                    );
                    let outcome = p.key(&enter);
                    self.dirty = true;
                    self.picker_outcome(outcome);
                }
            }
            // Only motion reaches here, never a pointer at rest, so a row
            // chosen with the keys stays chosen until the mouse moves.
            MouseEventKind::Moved if l.list.contains(x, y) => {
                let i = l.offset + (y - l.list.y) as usize;
                let Some(p) = self.picker.as_mut() else {
                    return;
                };
                if i < p.visible().len() && p.selected != i {
                    p.selected = i;
                    self.dirty = true;
                    self.preview_theme();
                }
            }
            MouseEventKind::Down(_) if !l.outer.contains(x, y) => {
                self.picker_outcome(Outcome::Cancel)
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                if let Some(p) = self.picker.as_mut() {
                    let n = p.visible().len();
                    p.selected = if m.kind == MouseEventKind::ScrollDown {
                        (p.selected + 1).min(n.saturating_sub(1))
                    } else {
                        p.selected.saturating_sub(1)
                    };
                }
                self.dirty = true;
                self.preview_theme();
            }
            _ => {}
        }
    }

    pub(super) fn sheet_outcome(&mut self, outcome: Outcome) {
        self.picker_outcome(outcome);
    }

    fn picker_outcome(&mut self, outcome: Outcome) {
        let kind = self.picker.as_ref().map(|p| p.kind.clone());
        match outcome {
            Outcome::Open => {}
            Outcome::Cancel => {
                self.close_picker();
                if matches!(
                    kind,
                    Some(Kind::ExportHow | Kind::ConfirmExportMerge | Kind::ConfirmExportClear)
                ) {
                    self.export = None;
                }
                if matches!(kind, Some(Kind::Lua | Kind::LuaInput)) {
                    self.lua_ui_done(None);
                }
                if let Some(Kind::ConfirmLoop(pane)) = kind {
                    self.loop_answered(pane, false);
                }
            }
            Outcome::Rename(i) => self.open_rename_prompt(i),
            Outcome::Kill(name) => self.confirm_kill(name),
            Outcome::CloseWorkspace(n) => {
                self.close_picker();
                self.close_workspace_number(n);
            }
            Outcome::Show(i) => {
                self.close_picker();
                self.show_closed(i);
            }
            Outcome::Submit(text) => {
                self.picker = None;
                match kind {
                    Some(Kind::RenameSession(i)) => self.rename_session(i, &text),
                    Some(Kind::RenameWorkspace(n)) => self.rename_workspace(n, &text),
                    Some(Kind::RenamePane(id)) => self.rename_pane(id, &text),
                    Some(Kind::SaveLayout) => self.save_layout(&text),
                    Some(Kind::ConfirmRestore) => self.accept_restore(text != "wait"),
                    Some(Kind::ConfirmQuit) => self.quit_on_purpose(),
                    Some(Kind::ConfirmUpdate) => self.run_action(crate::action::Action::Update),
                    Some(Kind::ExportHow) => self.export_plan(if text == "merge" {
                        crate::export::Mode::Merge
                    } else {
                        crate::export::Mode::Files
                    }),
                    Some(Kind::ConfirmExportMerge) => self.export_write(),
                    Some(Kind::ConfirmExportClear) => self.export_clear(),
                    Some(Kind::ConfirmKill(name)) => self.kill_server(name),
                    Some(Kind::ConfirmCloseWorkspace(n, ids)) => self.close_workspace_now(n, ids),
                    Some(Kind::ConfirmOpen(path)) => self.open_confirmed(path),
                    Some(Kind::ConfirmLoop(pane)) => self.loop_answered(pane, text == "local"),
                    Some(Kind::LuaInput) => self.lua_ui_done(Some(LuaChoice::Text(text))),
                    _ => {}
                }
            }
            Outcome::Accept(target) => {
                self.sheet_from = None;
                let query = self
                    .picker
                    .take()
                    .map(|p| p.query.trim().to_string())
                    .unwrap_or_default();
                match (kind, target) {
                    (Some(Kind::MoveWorkspace), Target::Session(i)) => {
                        self.move_workspace_to_session(Some(i), None)
                    }
                    (Some(Kind::MoveWorkspace), Target::NewSession) => {
                        self.move_workspace_to_session(None, Some(&query))
                    }
                    (_, Target::Session(i)) => self.switch_session(i),
                    (_, Target::NewSession) => self.new_session(Some(&query)),
                    (_, Target::Pane(id)) => self.reveal_pane(id),
                    (_, Target::Server(name)) => self.pick_server(name),
                    (_, Target::Bind(path, global)) => self.run_help_bind(path, global),
                    (_, Target::Action { name: line, .. } | Target::Run(line)) => {
                        self.run_command(&line)
                    }
                    (_, Target::Shell(line)) => self.run_shell(&line),
                    (_, Target::Button(toolbar, i)) => self.run_button(&toolbar, i),
                    (_, Target::Workspace(crate::app::SCRATCHPAD)) => {
                        if !self.scratch_shown {
                            self.run_action(crate::action::Action::ScratchpadToggle);
                        }
                    }
                    (_, Target::Theme(name)) => self.choose_theme(name),
                    (_, Target::Closed(i)) => self.reopen_closed(Some(i)),
                    (_, Target::Workspace(n)) => self.run_action(crate::action::Action::Workspace(
                        crate::action::WorkspaceTarget::Index(n),
                    )),
                    (_, Target::NewWorkspace) => {
                        self.run_action(crate::action::Action::Workspace(
                            crate::action::WorkspaceTarget::Empty,
                        ));
                        if !query.is_empty() {
                            self.rename_workspace(self.current, &query);
                        }
                    }
                    (_, Target::Lua(i)) => self.lua_ui_done(Some(LuaChoice::Item(i, query))),
                    (_, Target::Invalid) => {}
                }
            }
        }
        self.dirty = true;
    }

    /// A plugin's picker (`ranma.picker`): its items, matched as any picker's.
    pub(super) fn open_lua_picker(&mut self, spec: crate::luaui::PickerSpec) {
        let items = spec
            .items
            .into_iter()
            .enumerate()
            .map(|(i, (label, detail))| Item {
                label,
                detail,
                target: Target::Lua(i),
                current: false,
            })
            .collect();
        self.lua_ui = Some(spec.hooks);
        self.picker = Some(Picker::new(Kind::Lua, spec.title, items));
        self.dirty = true;
    }

    /// A plugin's prompt (`ranma.input`).
    pub(super) fn open_lua_input(&mut self, spec: crate::luaui::InputSpec) {
        self.lua_ui = Some(spec.hooks);
        self.picker = Some(Picker::prompt(Kind::LuaInput, spec.title, &spec.text));
        self.dirty = true;
    }

    /// A plugin's picker or prompt closed: call it back with what was chosen,
    /// or `on_cancel` with nothing. The hooks are taken first, so a callback
    /// can open the next picker.
    fn lua_ui_done(&mut self, choice: Option<LuaChoice>) {
        let Some(hooks) = self.lua_ui.take() else {
            return;
        };
        let lua = &self.config.lua;
        let get = |k: &Option<std::rc::Rc<mlua::RegistryKey>>| {
            k.as_ref()
                .and_then(|k| lua.registry_value::<mlua::Function>(k).ok())
        };
        match choice {
            None => {
                if let Some(f) = get(&hooks.on_cancel) {
                    self.call_lua(|_| f.call::<()>(()));
                }
            }
            Some(LuaChoice::Text(text)) => {
                if let Some(f) = get(&hooks.on_select) {
                    self.call_lua(|_| f.call::<()>(text));
                }
            }
            Some(LuaChoice::Item(i, query)) => {
                let items = hooks
                    .items
                    .as_ref()
                    .and_then(|k| lua.registry_value::<mlua::Table>(k).ok());
                if let (Some(f), Some(items)) = (get(&hooks.on_select), items) {
                    self.call_lua(|_| f.call::<()>((items.raw_get::<mlua::Value>(i + 1)?, query)));
                }
            }
        }
    }

    /// Show a pane wherever it is: its session, its workspace or the scratchpad.
    fn reveal_pane(&mut self, id: crate::layout::PaneId) {
        if let Some((si, _)) = self.locate_hidden(id) {
            self.switch_session(si);
        }
        match self.locate(id) {
            Some(SCRATCHPAD) => {
                self.scratch_shown = true;
            }
            Some(n) => self.switch_workspace(n),
            None => return,
        }
        self.focus(id);
        self.relayout();
    }

    /// `:!`: a command line through the shell in a centred float, started
    /// where the focused pane is. The float stays when the command ends,
    /// whatever `remain_on_exit` says, since what it printed is what it was
    /// run for. With no command it is a shell, which closes as any does.
    /// Closed, focus goes back to where it was.
    fn run_shell(&mut self, line: &str) {
        let command = (!line.is_empty()).then_some(line);
        let prior = self.focused();
        match self.open_pane_with(command, None, None, &[], Some((80, 80))) {
            Ok(id) => {
                if let Some(c) = command {
                    self.kept.insert(id);
                    // What ran, on the border: the line at the prompt is
                    // gone with the palette, and few commands set a title.
                    self.rename_pane(id, c);
                }
                if let Some(p) = prior {
                    self.return_focus.insert(id, p);
                }
            }
            Err(e) => self.status = Some(format!("shell failed: {e:#}")),
        }
        if self.mode == super::Mode::Wm {
            self.set_mode(super::Mode::Normal);
        }
    }

    /// Run a command line from the palette, as `ranma action` would. Like a bind
    /// from help, it leaves ranma in normal mode: the palette is not a mode.
    fn run_command(&mut self, line: &str) {
        let line = line.trim();
        let (name, arg) = match line.split_once(char::is_whitespace) {
            Some((n, a)) => (n, Some(a.trim())),
            None => (line, None),
        };
        if let Some(key) = self.config.commands.get(name).map(|c| c.func.clone()) {
            // A user command gets what follows its name, or nil.
            if let Ok(f) = self.config.lua.registry_value::<mlua::Function>(&key) {
                let arg = arg.filter(|a| !a.is_empty()).map(str::to_string);
                self.call_lua(|_| f.call::<()>(arg));
            }
            if self.mode == super::Mode::Wm {
                self.set_mode(super::Mode::Normal);
            }
            return;
        }
        match line.parse::<crate::action::Action>() {
            Ok(a) => self.run_action(a),
            Err(e) => self.status = Some(e.to_string()),
        }
        if self.mode == super::Mode::Wm {
            self.set_mode(super::Mode::Normal);
        }
    }

    /// Run a bind picked from help. A WM bind runs as if pressed in WM mode, but
    /// ranma returns to normal mode afterwards: help is a palette, not a mode.
    /// A key picked in help: run as if typed. A folder opens in WM mode,
    /// its panel up at once, since that is what was asked to see.
    pub(super) fn run_help_bind(&mut self, path: Vec<Chord>, global: bool) {
        let Some((&last, outer)) = path.split_last() else {
            return;
        };
        if global {
            self.run_bind(last, true);
            return;
        }
        let opens = crate::config::folder_binds(&self.config.binds, &path).is_some();
        if opens {
            self.enter_wm(self.config.settings.leader);
            self.folder = path;
            self.hint_on = self.config.settings.wm_mode_hint.is_some();
            self.hint_due = None;
            return;
        }
        self.folder = outer.to_vec();
        self.run_bind(last, false);
        self.folder.clear();
        if self.mode == super::Mode::Wm {
            self.set_mode(super::Mode::Normal);
        }
    }
}

/// The server switcher's rows, from what `status` answered. `own` is this
/// server's socket and `inside` the socket of the ranma the client runs inside;
/// `now` is seconds since the epoch.
pub(super) fn server_items(
    list: &[crate::proto::Status],
    own: Option<&std::path::Path>,
    inside: Option<&str>,
    now: u64,
) -> Vec<Item> {
    list.iter()
        .map(|s| {
            let sock = crate::ipc::server_socket(&s.name);
            let current = own == Some(sock.as_path());
            let mut detail = vec![
                if current {
                    "this one".to_string()
                } else if inside == sock.to_str() {
                    "this terminal runs inside it".to_string()
                } else if s.attached {
                    "attached elsewhere".to_string()
                } else {
                    "detached".to_string()
                },
                format!("{} pane{}", s.panes, if s.panes == 1 { "" } else { "s" }),
                s.sessions.join(", "),
                crate::client::ago(now.saturating_sub(s.last_active)),
            ];
            if s.build != crate::update::BUILD_SHA {
                detail.push("other build".into());
            }
            Item {
                label: s.name.clone(),
                detail: detail.join(" · "),
                target: Target::Server(s.name.clone()),
                current,
            }
        })
        .collect()
}

/// What a plugin's picker or prompt ended with.
enum LuaChoice {
    /// The item at this index (from 0), and the query typed.
    Item(usize, String),
    /// The text a prompt was submitted with.
    Text(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Status;

    fn status(name: &str, attached: bool, build: &str) -> Status {
        Status {
            name: name.into(),
            attached,
            clients: usize::from(attached),
            panes: if name == "1" { 1 } else { 6 },
            sessions: vec!["main".into(), "ai".into()],
            last_active: 1000,
            build: build.into(),
        }
    }

    fn values<'a>(all: &'a [(String, Vec<ArgValue>)], action: &str) -> Vec<&'a str> {
        all.iter()
            .find(|(n, _)| n == action)
            .map(|(_, v)| v.iter().map(|v| v.text.as_str()).collect())
            .unwrap_or_default()
    }

    /// The palette offers what ranma has for an action's argument, then the
    /// words its hint names, and every one of them runs as offered.
    #[test]
    fn the_palette_offers_what_each_action_can_take() {
        let (mut a, _events) = crate::app::testing::app(Some(
            r#"ranma.profile("zen", { set = { layout = "monocle" } })
               ranma.profile("phone", { set = { layout = "monocle" } })
               ranma.toolbar("touch", { buttons = { { "+", "new_pane" } } })
               ranma.mode("vi", { binds = { h = "send left" } })
               ranma.module("feed", { render = function() return "x" end })"#,
        ));
        a.use_profile(Some("zen"));
        let all = a.arg_values();
        assert_eq!(values(&all, "profile"), ["phone", "zen", "none"]);
        let zen = &all.iter().find(|(n, _)| n == "profile").unwrap().1[1];
        assert!(zen.current);
        assert_eq!(
            values(&all, "toolbar"),
            ["touch", "touch on", "touch off", "touch toggle"]
        );
        assert_eq!(values(&all, "mode"), ["vi"]);
        assert!(values(&all, "module_click").contains(&"feed"));
        assert_eq!(values(&all, "session"), ["main", "next", "prev"]);
        assert_eq!(values(&all, "workspace")[0], "1");
        assert!(values(&all, "workspace").ends_with(&["next", "prev", "empty", "last"]));
        assert_eq!(values(&all, "focus").len(), 7);
        // Nothing to offer, nothing listed: a free argument, or none.
        assert!(values(&all, "exec").is_empty());
        assert!(values(&all, "close_pane").is_empty());
        for (name, vals) in &all {
            for v in vals {
                let line = format!("{name} {}", v.text);
                assert!(line.parse::<crate::action::Action>().is_ok(), "{line}");
            }
        }
    }

    #[test]
    fn server_rows_say_where_you_are_and_what_each_holds() {
        let here = crate::update::BUILD_SHA;
        let list = [
            status("1", true, here),
            status("2", true, "older"),
            status("3", false, here),
            status("4", false, here),
        ];
        let own = crate::ipc::server_socket("1");
        let inside = crate::ipc::server_socket("4");
        let items = server_items(&list, Some(&own), inside.to_str(), 1000 + 46 * 60);
        let details: Vec<&str> = items.iter().map(|i| i.detail.as_str()).collect();
        assert_eq!(
            details,
            [
                "this one · 1 pane · main, ai · 46m ago",
                "attached elsewhere · 6 panes · main, ai · 46m ago · other build",
                "detached · 6 panes · main, ai · 46m ago",
                "this terminal runs inside it · 6 panes · main, ai · 46m ago",
            ]
        );
        assert!(items[0].current && !items[1].current);
        assert_eq!(items[2].target, Target::Server("3".into()));
    }

    #[test]
    fn ctrl_x_asks_before_killing_and_only_a_yes_kills() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let items = server_items(&[status("2", false, "x")], None, None, 1000);
        let mut p = Picker::new(Kind::Servers, "servers", items);
        let ctrl_x = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);
        assert_eq!(p.key(&ctrl_x), Outcome::Kill("2".into()));
        // Elsewhere, Ctrl+X is not a kill.
        let mut sessions = Picker::new(Kind::Sessions, "sessions", Vec::new());
        assert_eq!(sessions.key(&ctrl_x), Outcome::Open);

        let config = crate::config::load_from(None, None, None).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(config, tx, 80, 24);
        app.confirm_kill("2".into());
        assert_eq!(
            app.picker().map(|p| p.kind.clone()),
            Some(Kind::ConfirmKill("2".into()))
        );
        app.picker_key(&KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(app.picker().is_none(), "anything but yes cancels");
    }

    #[test]
    fn enter_on_a_server_asks_the_event_loop_to_move_there() {
        let config = crate::config::load_from(None, None, None).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(config, tx, 80, 24);
        app.open_server_switcher(vec![status("2", true, "x"), status("3", false, "x")]);
        app.picker_key(&KeyEvent::new(
            crossterm::event::KeyCode::Down,
            crossterm::event::KeyModifiers::NONE,
        ));
        app.picker_key(&KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        ));
        assert_eq!(app.switch_requested.as_deref(), Some("3"));
        app.run_action("attach 7".parse().unwrap());
        assert_eq!(app.switch_requested.as_deref(), Some("7"));
    }

    #[test]
    fn help_names_a_lua_bind_by_its_desc() {
        let config = crate::config::load_from(
            None,
            None,
            Some(
                r#"ranma.bind("h", function() end, { desc = "history" })
ranma.bind("y", function() end)"#,
            ),
        )
        .unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let a = App::new(config, tx, 80, 24);
        let labels: Vec<String> = a.help_items().into_iter().map(|i| i.label).collect();
        assert!(
            labels
                .iter()
                .any(|l| l.contains(" h ") && l.ends_with("history")),
            "{labels:?}"
        );
        assert!(
            labels
                .iter()
                .any(|l| l.contains(" y ") && l.ends_with("<lua function>"))
        );
    }

    // ---- the switchers, driven by keys -----------------------------------------

    use crate::app::session::Session;
    use crossterm::event::{KeyCode, KeyModifiers};

    /// Sessions `main` (workspace 1: panes 1, 2) and `ai` (workspace 2: 3),
    /// with no processes behind them: switching is bookkeeping.
    fn two_sessions() -> App {
        let (mut a, _events) = crate::app::testing::app(None);
        for id in [1, 2] {
            let ws = a.workspaces.get_mut(&1).unwrap();
            ws.tree
                .insert(id, None, None, crate::layout::Placement::Dwindle);
            ws.focused = Some(1);
        }
        let mut ai = Session::new("ai");
        ai.workspaces.clear();
        let mut ws = crate::workspace::Workspace::default();
        ws.tree
            .insert(3, None, None, crate::layout::Placement::Dwindle);
        ws.focused = Some(3);
        ai.workspaces.insert(2, ws);
        ai.current = 2;
        a.sessions.push(ai);
        a
    }

    fn keys(a: &mut App, text: &str) {
        for c in text.chars() {
            a.picker_key(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
    }

    fn press(a: &mut App, code: KeyCode) {
        a.picker_key(&KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn rows(a: &App) -> Vec<(String, String, bool)> {
        a.picker
            .as_ref()
            .unwrap()
            .visible()
            .iter()
            .map(|it| (it.label.clone(), it.detail.clone(), it.current))
            .collect()
    }

    #[test]
    fn the_pane_switcher_lists_every_session_and_goes_where_the_pane_is() {
        let mut a = two_sessions();
        a.open_pane_switcher();
        let row = |l: &str, d: &str, c: bool| (l.to_string(), d.to_string(), c);
        assert_eq!(
            rows(&a),
            [
                row("pane 1", "main · 1", true),
                row("pane 2", "main · 1", false),
                row("pane 3", "ai · 2", false),
            ]
        );
        // Typed to narrow, Enter to go: the other session, its workspace,
        // the pane focused.
        keys(&mut a, "3");
        press(&mut a, KeyCode::Enter);
        assert!(a.picker.is_none());
        assert_eq!(
            (a.session_name(), a.current, a.focused()),
            ("ai", 2, Some(3))
        );
        // Escape closes without going anywhere.
        a.open_pane_switcher();
        press(&mut a, KeyCode::Esc);
        assert!(a.picker.is_none());
        assert_eq!(a.session_name(), "ai");
    }

    #[test]
    fn the_session_switcher_switches_and_renames() {
        let mut a = two_sessions();
        a.open_session_switcher();
        let labels: Vec<String> = rows(&a).into_iter().map(|r| r.0).collect();
        assert_eq!(labels, ["main", "ai"]);
        assert_eq!(rows(&a)[0].1, "2 panes · current");
        assert_eq!(rows(&a)[1].1, "1 pane");
        keys(&mut a, "ai");
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.session_name(), "ai");

        // ctrl+r on a session renames it, through a prompt holding its name.
        a.open_session_switcher();
        a.picker_key(&KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
        let p = a.picker.as_ref().unwrap();
        assert!(matches!(p.kind, Kind::RenameSession(_)));
        a.picker_key(&KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        keys(&mut a, "agents");
        press(&mut a, KeyCode::Enter);
        assert!(a.sessions.iter().any(|s| s.name == "agents"));
        assert!(a.status.as_deref().is_some_and(|s| s.contains("to agents")));
    }

    #[test]
    fn workspaces_and_panes_are_named_through_a_prompt() {
        let mut a = two_sessions();
        a.open_rename_workspace();
        keys(&mut a, "build");
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.workspaces[&1].name.as_deref(), Some("build"));
        // The prompt starts from the name; emptied, it clears it.
        a.open_rename_workspace();
        assert_eq!(a.picker.as_ref().unwrap().query, "build");
        a.picker_key(&KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.workspaces[&1].name, None);
    }

    #[test]
    fn a_workspace_is_sent_to_another_session_from_its_picker() {
        let mut a = two_sessions();
        a.open_move_workspace();
        let p = a.picker.as_ref().unwrap();
        // It starts on a session that is not this one.
        assert!(!p.visible()[p.selected].current);
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.session_name(), "ai", "it follows the workspace");
        assert!(a.active().contains(1) && a.active().contains(2));
        assert!(
            !a.sessions.iter().any(|s| s.name == "main"),
            "main had no panes left"
        );
        // An empty workspace has nothing to send, and says so.
        a.switch_workspace(5);
        a.open_move_workspace();
        assert!(a.picker.is_none());
        assert_eq!(a.status.as_deref(), Some("workspace 5 is empty"));
    }
}
