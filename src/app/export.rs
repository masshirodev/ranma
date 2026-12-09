//! `export_settings` in the app: which way, the question before a merge, the
//! check after either, and the question whether to clear `settings.toml`.
//! What gets written is planned in `crate::export`; this asks, writes, loads
//! the configuration again without `settings.toml` and compares.
//!
//! Every step takes the config directory (and hako's) as given, so tests run
//! it over a directory of their own; the action passes the real ones.

use std::path::{Path, PathBuf};

use super::App;
use crate::config;
use crate::export::{self, Mode, Plan, Saved};
use crate::picker::{Kind, Picker};
use crate::toast::Level;

/// An export waiting on a question.
#[derive(Debug, Clone)]
pub(crate) struct PendingExport {
    dir: PathBuf,
    hako: Option<PathBuf>,
    saved: Saved,
    /// Planned, waiting for the merge question; or written, waiting for
    /// the clear question.
    plan: Option<Plan>,
}

impl App {
    /// The action: in the config directory there is.
    pub(super) fn export_settings(&mut self, mode: Option<Mode>) {
        let Some(dir) = self.config_dir.clone() else {
            self.status = Some("export_settings: no config directory".into());
            return;
        };
        self.export_settings_in(&dir, crate::hako::dir(), mode);
    }

    pub(super) fn export_settings_in(
        &mut self,
        dir: &Path,
        hako: Option<PathBuf>,
        mode: Option<Mode>,
    ) {
        self.export = None;
        if let Some(st) = &self.settings {
            if !st.panel.unsaved().is_empty() {
                self.status = Some(
                    "export_settings takes what the panel saved: w saves the edits first".into(),
                );
                return;
            }
            // The export reloads the configuration; the panel would show
            // what it opened with.
            self.settings = None;
            self.relayout();
            self.after_settings_closed(true);
        }
        let saved = {
            let v = self.config.values.borrow();
            export::saved(&v.options, &v.layers)
        };
        if saved.is_empty() {
            self.status = Some("export_settings: the settings panel has saved nothing".into());
            return;
        }
        self.export = Some(PendingExport {
            dir: dir.to_path_buf(),
            hako,
            saved,
            plan: None,
        });
        match mode {
            Some(m) => self.export_plan(m),
            None => {
                let n = self.export.as_ref().map_or(0, |e| e.saved.keys().len());
                self.picker = Some(Picker::question(
                    Kind::ExportHow,
                    "export settings",
                    format!(
                        "Export the {n} setting{} the panel saved: as files of ranma's own to load (f), or merged into init.lua and the theme (m)?",
                        if n == 1 { "" } else { "s" }
                    ),
                ));
                self.dirty = true;
            }
        }
    }

    /// The theme the configuration selects without a profile (the panel's,
    /// else the files'), and its file when it is one of the person's.
    fn export_theme(&self, dir: &Path) -> (String, Option<PathBuf>) {
        let v = self.config.values.borrow();
        let name = crate::options::get(&v.layers.panel_set, "theme")
            .or_else(|| crate::options::get(&v.layers.file_set, "theme"))
            .and_then(toml::Value::as_str)
            .map_or_else(|| self.config.settings.theme.clone(), str::to_string);
        let file = dir.join("themes").join(format!("{name}.toml"));
        let file = file.is_file().then_some(file);
        (name, file)
    }

    /// The way is chosen: plan it, then ask (a merge) or write (files).
    pub(super) fn export_plan(&mut self, mode: Mode) {
        let Some(pending) = self.export.clone() else {
            return;
        };
        let (theme, theme_file) = self.export_theme(&pending.dir);
        let planned = match mode {
            Mode::Files => export::plan_files(&pending.dir, &pending.saved, &theme),
            Mode::Merge => {
                export::plan_merge(&pending.dir, &pending.saved, &theme, theme_file.as_deref())
            }
        };
        let plan = match planned {
            Ok(p) => p,
            Err(e) => {
                self.export = None;
                self.export_failed(format!("{e:#}"));
                return;
            }
        };
        if let Some(p) = self.export.as_mut() {
            p.plan = Some(plan.clone());
        }
        match mode {
            Mode::Files => self.export_write(),
            Mode::Merge => {
                let files: Vec<String> = plan
                    .paths()
                    .iter()
                    .map(|p| shown(&pending.dir, p))
                    .collect();
                self.picker = Some(Picker::question(
                    Kind::ConfirmExportMerge,
                    "export settings",
                    format!(
                        "Merge {} setting{} into {}?   y or Enter merges · any other key cancels",
                        plan.keys.len(),
                        if plan.keys.len() == 1 { "" } else { "s" },
                        files.join(", ")
                    ),
                ));
                self.dirty = true;
            }
        }
    }

    /// Write the plan, load the configuration without `settings.toml`, and
    /// compare. A merge that does not come out the same is put back; the
    /// files way leaves its files (loading them is the person's step) and
    /// says what is missing.
    pub(super) fn export_write(&mut self) {
        let Some(pending) = self.export.clone() else {
            return;
        };
        let Some(plan) = pending.plan.clone() else {
            return;
        };
        if let Err(e) = export::apply(&plan) {
            self.export = None;
            self.export_failed(format!("{e:#}"));
            return;
        }
        let profile = self.config.profile.clone();
        let wrong = match config::load_without_panel(
            &pending.dir,
            pending.hako.as_deref(),
            profile.as_deref(),
        ) {
            Ok(after) => {
                let b = self.config.values.borrow();
                let a = after.values.borrow();
                export::mismatches(
                    (&b.options, &b.layers),
                    (&a.options, &a.layers),
                    plan.theme.as_deref(),
                )
            }
            Err(e) => vec![format!("the configuration does not load: {e:#}")],
        };
        let files: Vec<String> = plan
            .paths()
            .iter()
            .map(|p| shown(&pending.dir, p))
            .collect();
        if !wrong.is_empty() {
            self.export = None;
            match plan.mode {
                Mode::Merge => {
                    export::rollback(&plan);
                    self.export_failed(format!(
                        "export_settings: the merge did not come out the same, so every file is back as it was: {}",
                        wrong.join("; ")
                    ));
                }
                Mode::Files => {
                    let wired = std::fs::read_to_string(pending.dir.join("init.lua"))
                        .is_ok_and(|s| requires_module(&s));
                    let text = if wired {
                        format!(
                            "export_settings: wrote {}, but loading them does not give what the panel saved ({}); settings.toml is kept",
                            files.join(", "),
                            wrong.join("; ")
                        )
                    } else {
                        format!(
                            "export_settings: wrote {}. Add require(\"{}\") at the end of init.lua, then export again to clear settings.toml",
                            files.join(", "),
                            export::LUA_MODULE
                        )
                    };
                    crate::journal::info(text.clone());
                    self.toast(
                        text,
                        Level::Normal,
                        Some(std::time::Duration::from_secs(15)),
                    );
                }
            }
            return;
        }
        crate::journal::info(format!("export_settings: wrote {}", files.join(", ")));
        self.picker = Some(Picker::question(
            Kind::ConfirmExportClear,
            "export settings",
            format!(
                "Wrote {}, and they give what the panel saved. Clear the exported settings from settings.toml?   y or Enter clears · any other key keeps them",
                files.join(", ")
            ),
        ));
        self.dirty = true;
    }

    /// Take the exported options out of `settings.toml`: the file goes when
    /// nothing is left in it. The reload the write sets off reads the
    /// configuration from the person's files alone.
    pub(super) fn export_clear(&mut self) {
        let Some(pending) = self.export.take() else {
            return;
        };
        let path = pending.dir.join(config::SETTINGS_FILE);
        let result = config::read_settings_file(&path).and_then(|file| {
            let set: Vec<String> = pending.saved.set.iter().map(|(k, _)| k.clone()).collect();
            let theme: Vec<String> = pending.saved.theme.iter().map(|(k, _)| k.clone()).collect();
            let left = export::without(&file, &set, &theme);
            if left.set.is_empty() && left.theme.is_empty() {
                match std::fs::remove_file(&path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                    _ => Ok(()),
                }
            } else {
                config::write_settings_file(&path, &left)
            }
        });
        match result {
            Ok(()) => {
                let kept = &pending.saved.kept;
                let text = if kept.is_empty() {
                    "settings.toml cleared: your files hold those settings now".to_string()
                } else {
                    format!(
                        "settings.toml cleared but for what names no option now: {}",
                        kept.join(", ")
                    )
                };
                crate::journal::info(format!("export_settings: {text}"));
                self.toast(text, Level::Normal, None);
            }
            Err(e) => self.export_failed(format!("export_settings: clearing settings.toml: {e:#}")),
        }
    }

    fn export_failed(&mut self, text: String) {
        let text = if text.starts_with("export_settings") {
            text
        } else {
            format!("export_settings: {text}")
        };
        crate::journal::error(text.clone());
        self.toast(
            text,
            Level::Urgent,
            Some(std::time::Duration::from_secs(15)),
        );
    }
}

/// A path as the person knows it: under the config directory, from there.
fn shown(dir: &Path, p: &Path) -> String {
    p.strip_prefix(dir)
        .map_or_else(|_| p.display().to_string(), |r| r.display().to_string())
}

/// Whether init.lua loads the files way's module.
fn requires_module(src: &str) -> bool {
    let m = export::LUA_MODULE;
    [
        format!("require(\"{m}\")"),
        format!("require('{m}')"),
        format!("require \"{m}\""),
        format!("require '{m}'"),
    ]
    .iter()
    .any(|r| src.contains(r.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    /// A config directory of its own, removed when dropped.
    struct Dir(PathBuf);

    impl Dir {
        fn new(files: &[(&str, &str)]) -> Dir {
            let d = std::env::temp_dir().join(format!(
                "ranma-export-app-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            for (name, text) in files {
                let p = d.join(name);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, text).unwrap();
            }
            Dir(d)
        }

        fn read(&self, name: &str) -> Option<String> {
            std::fs::read_to_string(self.0.join(name)).ok()
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.0.join(name), text).unwrap();
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An app on the directory's configuration, settings.toml and all.
    fn app(dir: &Dir) -> App {
        let config = config::load_dir(Some(&dir.0), None).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.layouts_dir = None;
        a.config_dir = Some(dir.0.clone());
        a
    }

    fn key(a: &mut App, c: char) {
        a.picker_key(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }

    fn asked(a: &App) -> Option<Kind> {
        a.picker.as_ref().map(|p| p.kind.clone())
    }

    fn toasts(a: &App) -> Vec<String> {
        let screen = crate::layout::Rect {
            x: 0,
            y: 0,
            w: 400,
            h: 100,
        };
        a.toasts
            .layout(screen, 0)
            .into_iter()
            .map(|(t, _, _)| t.text.clone())
            .collect()
    }

    /// Every option the directory's files give, without settings.toml.
    fn files_say(dir: &Dir, key: &str) -> Option<toml::Value> {
        let c = config::load_without_panel(&dir.0, None, None).unwrap();
        let v = c.values.borrow();
        crate::options::get(&v.layers.file_set, key)
            .or_else(|| crate::options::get(&v.layers.file_theme, key))
            .cloned()
    }

    const INIT: &str =
        "-- mine\nranma.set({\n\tlayout = \"dwindle\", -- why\n\tmouse = \"click\",\n})\n";
    const THEME: &str = "# my colours\n[gaps]\ninner = 2 # roomy\n";
    const PANEL: &str = "[set]\nlayout = \"master\"\ntheme = \"mine\"\nscrollback_lines = 5000\n\n[set.wm_mode]\nsticky = false\n\n[theme.gaps]\ninner = 0\n\n[theme.border]\nstyle = \"plain\"\n";

    #[test]
    fn merge_asks_writes_checks_and_clears() {
        let dir = Dir::new(&[
            ("init.lua", INIT),
            ("themes/mine.toml", THEME),
            ("settings.toml", PANEL),
        ]);
        let mut a = app(&dir);
        a.export_settings_in(&dir.0, None, None);
        assert_eq!(asked(&a), Some(Kind::ExportHow));
        key(&mut a, 'm');
        assert_eq!(asked(&a), Some(Kind::ConfirmExportMerge));
        let msg = a.picker.as_ref().unwrap().message.clone().unwrap();
        assert!(
            msg.contains("Merge 6 settings into init.lua, themes/mine.toml"),
            "{msg}"
        );
        assert_eq!(
            dir.read("init.lua").as_deref(),
            Some(INIT),
            "nothing before y"
        );
        key(&mut a, 'y');
        assert_eq!(
            asked(&a),
            Some(Kind::ConfirmExportClear),
            "{:?}",
            toasts(&a)
        );

        let init = dir.read("init.lua").unwrap();
        assert!(init.contains("\tlayout = \"master\", -- why\n"), "{init}");
        assert!(init.contains(crate::export::MERGE_MARK), "{init}");
        let theme = dir.read("themes/mine.toml").unwrap();
        assert!(
            theme.starts_with("# my colours\n[gaps]\ninner = 0 # roomy\n"),
            "{theme}"
        );
        assert_eq!(files_say(&dir, "layout").unwrap().as_str(), Some("master"));
        assert_eq!(
            files_say(&dir, "wm_mode.sticky"),
            Some(toml::Value::Boolean(false))
        );
        assert_eq!(
            files_say(&dir, "border.style").unwrap().as_str(),
            Some("plain")
        );

        key(&mut a, 'y');
        assert!(dir.read("settings.toml").is_none(), "emptied, so gone");
        assert!(a.export.is_none());
        assert!(
            toasts(&a)
                .iter()
                .any(|t| t.contains("settings.toml cleared"))
        );
    }

    #[test]
    fn a_merge_that_does_not_come_out_the_same_is_put_back() {
        // A later set inside a function wins over the value the merge writes.
        let init = format!(
            "{INIT}local function later() ranma.set({{ layout = \"manual\" }}) end\nlater()\n"
        );
        let dir = Dir::new(&[
            ("init.lua", &init),
            ("settings.toml", "[set]\nlayout = \"master\"\n"),
        ]);
        let mut a = app(&dir);
        a.export_settings_in(&dir.0, None, Some(Mode::Merge));
        key(&mut a, 'y');
        assert_eq!(asked(&a), None);
        assert_eq!(
            dir.read("init.lua").as_deref(),
            Some(init.as_str()),
            "put back"
        );
        assert!(dir.read("settings.toml").is_some());
        let t = toasts(&a).join("\n");
        assert!(
            t.contains("layout: \"manual\" instead of \"master\""),
            "{t}"
        );
        assert!(a.export.is_none());
    }

    #[test]
    fn files_say_to_require_the_module_then_clear_once_it_is() {
        let dir = Dir::new(&[
            ("init.lua", INIT),
            ("themes/mine.toml", THEME),
            ("settings.toml", PANEL),
        ]);
        let mut a = app(&dir);
        a.export_settings_in(&dir.0, None, Some(Mode::Files));
        assert_eq!(asked(&a), None, "the files are not loaded yet");
        let t = toasts(&a).join("\n");
        assert!(t.contains("require(\"panel_settings\")"), "{t}");
        assert!(dir.read("lua/panel_settings.lua").is_some());
        assert!(dir.read("themes/mine-panel.toml").is_some());
        assert_eq!(
            dir.read("init.lua").as_deref(),
            Some(INIT),
            "the person's file untouched"
        );
        assert!(dir.read("settings.toml").is_some());

        dir.write("init.lua", &format!("{INIT}require(\"panel_settings\")\n"));
        let mut a = app(&dir);
        a.export_settings_in(&dir.0, None, Some(Mode::Files));
        assert_eq!(
            asked(&a),
            Some(Kind::ConfirmExportClear),
            "{:?}",
            toasts(&a)
        );
        key(&mut a, 'n');
        assert!(a.export.is_none());
        assert!(dir.read("settings.toml").is_some(), "kept on no");
        assert_eq!(
            files_say(&dir, "theme").unwrap().as_str(),
            Some("mine-panel")
        );
        assert_eq!(files_say(&dir, "gaps.inner").unwrap().as_integer(), Some(0));
    }

    #[test]
    fn files_loaded_but_wrong_keep_settings_toml_and_say_why() {
        let dir = Dir::new(&[("settings.toml", "[set]\nlayout = \"master\"\n")]);
        app(&dir).export_settings_in(&dir.0, None, Some(Mode::Files));
        assert!(dir.read("lua/panel_settings.lua").is_some());
        // Loaded, but something after it says otherwise.
        dir.write(
            "init.lua",
            "require(\"panel_settings\")\nranma.set({ layout = \"manual\" })\n",
        );
        let mut a = app(&dir);
        a.export_settings_in(&dir.0, None, Some(Mode::Files));
        assert_eq!(asked(&a), None);
        let t = toasts(&a).join("\n");
        assert!(t.contains("settings.toml is kept"), "{t}");
        assert!(
            t.contains("layout: \"manual\" instead of \"master\""),
            "{t}"
        );
    }

    #[test]
    fn clearing_keeps_what_no_option_names() {
        let dir = Dir::new(&[(
            "settings.toml",
            "[set]\nlayout = \"master\"\n\n[set.gone_plugin]\nx = 1\n",
        )]);
        let mut a = app(&dir);
        a.export_settings_in(&dir.0, None, Some(Mode::Merge));
        key(&mut a, 'y');
        assert_eq!(
            asked(&a),
            Some(Kind::ConfirmExportClear),
            "{:?}",
            toasts(&a)
        );
        key(&mut a, 'y');
        let left = dir.read("settings.toml").unwrap();
        assert!(
            left.contains("gone_plugin") && !left.contains("layout"),
            "{left}"
        );
        assert!(toasts(&a).iter().any(|t| t.contains("gone_plugin.x")));
    }

    #[test]
    fn nothing_saved_unsaved_edits_a_refusal_and_cancelling() {
        let dir = Dir::new(&[]);
        let mut a = app(&dir);
        a.export_settings_in(&dir.0, None, None);
        assert!(a.status.as_deref().unwrap().contains("saved nothing"));
        assert!(a.picker.is_none());

        let dir = Dir::new(&[
            ("settings.toml", "[set]\nlayout = \"master\"\n"),
            ("lua/panel_settings.lua", "-- mine\n"),
        ]);
        let mut a = app(&dir);
        a.export_settings_in(&dir.0, None, None);
        key(&mut a, 'x');
        assert!(
            a.picker.is_none() && a.export.is_none(),
            "any other key cancels"
        );
        a.export_settings_in(&dir.0, None, None);
        key(&mut a, 'f');
        assert!(a.export.is_none());
        assert!(toasts(&a).iter().any(|t| t.contains("not one ranma wrote")));
        a.export_settings_in(&dir.0, None, Some(Mode::Merge));
        key(&mut a, 'n');
        assert!(a.export.is_none());
        assert!(
            dir.read("init.lua").is_none(),
            "cancelled before anything was written"
        );

        a.open_settings();
        let st = a.settings.as_mut().unwrap();
        st.panel.entries[0].pend = Some(Some(toml::Value::String("changed".into())));
        a.export_settings_in(&dir.0, None, None);
        assert!(
            a.status
                .as_deref()
                .unwrap()
                .contains("w saves the edits first")
        );
        assert!(a.settings.is_some(), "the panel stays, edits and all");
    }

    #[test]
    fn the_panel_e_key_exports_what_is_saved() {
        let dir = Dir::new(&[("settings.toml", "[set]\nlayout = \"master\"\n")]);
        let mut a = app(&dir);
        a.open_settings();
        let st = a.settings.as_mut().unwrap();
        assert_eq!(
            st.panel
                .key(&KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE)),
            crate::settings::Outcome::Export
        );
        st.panel.entries[0].pend = Some(Some(toml::Value::String("changed".into())));
        assert_eq!(
            st.panel
                .key(&KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE)),
            crate::settings::Outcome::Stay
        );
        assert!(st.panel.error.as_deref().unwrap().contains("w saves"));
        assert!(requires_module("x\nrequire 'panel_settings'\n"));
        assert!(!requires_module("require('other')"));
        assert_eq!(shown(Path::new("/a"), Path::new("/a/b/c")), "b/c");
        assert_eq!(shown(Path::new("/a"), Path::new("/x")), "/x");
    }
}
