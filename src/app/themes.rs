//! `choose_theme`: a picker over the themes there are, showing each as the
//! selection moves onto it (DESIGN.md, "A theme picker that shows each
//! theme"). Enter keeps it, written to `settings.toml` as the settings panel
//! writes its own changes; Esc, or anything else that closes the picker,
//! puts the theme back as it was.

use super::App;
use crate::config;
use crate::picker::{Item, Kind, Picker, Target};
use crate::theme::Theme;

/// The theme in force when the picker opened, to go back to.
pub(super) struct Preview {
    theme: Theme,
    name: String,
}

impl App {
    /// A theme as the configuration builds it: the named file, with
    /// `settings.toml`'s `[theme]` over it, and the theme keys of the profile
    /// in use over that.
    fn theme_over(&self, name: &str) -> anyhow::Result<Theme> {
        let dirs = crate::theme::theme_dirs(self.config_dir.as_deref());
        let overlay = {
            let v = self.config.values.borrow();
            v.layers.with_profile_theme(v.layers.panel_theme.clone())
        };
        Ok(crate::theme::load_over(name, &dirs, Some(&overlay))?.0)
    }

    pub(super) fn open_theme_picker(&mut self) {
        let current = self.config.settings.theme.clone();
        let items = crate::theme::names(self.config_dir.as_deref())
            .into_iter()
            .map(|name| {
                // A theme that would not load says why, and is not shown. One
                // that lacks roles the bar names loads, and says which are
                // drawn as normal in it.
                let detail = match self.theme_over(&name) {
                    Ok(t) => missing_detail(&self.config.missing_roles_in(&t)),
                    Err(e) => format!("✗ {}", first_line(&format!("{e:#}"))),
                };
                Item {
                    current: name == current,
                    label: name.clone(),
                    detail,
                    target: Target::Theme(name),
                }
            })
            .collect();
        let mut p = Picker::new(Kind::Themes, "themes", items);
        p.select_current();
        self.theme_preview = Some(Preview {
            theme: self.config.theme.clone(),
            name: current,
        });
        self.picker = Some(p);
        self.dirty = true;
    }

    /// The selection moved: show the theme under it.
    pub(super) fn preview_theme(&mut self) {
        let Some(p) = self.picker.as_ref().filter(|p| p.kind == Kind::Themes) else {
            return;
        };
        let Some(Target::Theme(name)) = p.visible().get(p.selected).map(|it| it.target.clone())
        else {
            return;
        };
        if let Ok(t) = self.theme_over(&name) {
            self.show_theme(t);
        }
    }

    fn show_theme(&mut self, theme: Theme) {
        self.return_bar();
        self.own_colors = None;
        self.config.theme = theme;
        self.adopt_colors();
        self.module_generation += 1;
        self.module_values.clear();
        self.schedule_modules(std::time::Instant::now());
        self.relayout();
        self.dirty = true;
    }

    /// The picker closed without a choice: the theme it opened on again.
    pub(super) fn end_theme_preview(&mut self) {
        if let Some(prev) = self.theme_preview.take()
            && self.config.theme != prev.theme
        {
            self.show_theme(prev.theme);
            self.config.settings.theme = prev.name;
        }
    }

    /// Enter on a theme: keep it, and write it to `settings.toml` so the next
    /// start (and the reload the write sets off) has it too.
    pub(super) fn choose_theme(&mut self, name: String) {
        let previous = self
            .theme_preview
            .take()
            .map_or_else(|| self.config.settings.theme.clone(), |p| p.name);
        let theme = match self.theme_over(&name) {
            Ok(t) => t,
            Err(e) => {
                self.status = Some(format!("theme {name}: {e:#}"));
                return;
            }
        };
        self.show_theme(theme);
        self.config.settings.theme = name.clone();
        let Some(dir) = self.config_dir.clone() else {
            self.status = Some("no config directory to save settings.toml in".into());
            return;
        };
        let path = dir.join(config::SETTINGS_FILE);
        let saved = config::read_settings_file(&path).and_then(|mut file| {
            file.set
                .insert("theme".into(), toml::Value::String(name.clone()));
            std::fs::create_dir_all(&dir)?;
            config::write_settings_file(&path, &file)?;
            Ok(file)
        });
        match saved {
            Ok(file) => {
                // The profile in use sets the theme after settings.toml:
                // saved, it waits, and the reload the write sets off puts
                // the profile's back. Said, not left to look like a revert.
                let profile = self
                    .config
                    .values
                    .borrow()
                    .layers
                    .profile
                    .as_ref()
                    .and_then(|p| Some((p.name.clone(), p.set.get("theme")?.as_str()?.to_string())))
                    .filter(|(_, t)| *t != name);
                if let Some((p, theirs)) = profile {
                    let msg = format!(
                        "profile {p} sets theme to {theirs}; {name} is saved but won't take while {p} is in use"
                    );
                    crate::journal::warn(&msg);
                    self.toast(
                        msg,
                        crate::toast::Level::Normal,
                        Some(std::time::Duration::from_secs(15)),
                    );
                }
                self.config.values.borrow_mut().layers.panel_set = file.set;
                self.emit_option_change(
                    "theme",
                    Some(toml::Value::String(name)),
                    Some(toml::Value::String(previous)),
                    true,
                );
            }
            Err(e) => self.status = Some(format!("saving the theme: {e:#}")),
        }
    }
}

/// A theme's row, when it lacks roles the bar or title row name.
fn missing_detail(missing: &[(String, Vec<String>)]) -> String {
    if missing.is_empty() {
        return String::new();
    }
    let roles: Vec<String> = missing
        .iter()
        .map(|(r, _)| format!("`[roles.{r}]`"))
        .collect();
    format!("no {}: drawn as normal", roles.join(", "))
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::missing_detail;
    use crate::app::App;
    use std::path::{Path, PathBuf};

    /// An app whose config directory is a test's own, holding `files`
    /// (path, text): never the user's, which these tests would write to.
    fn app_in(tag: &str, files: &[(&str, &str)], src: &str) -> (App, PathBuf) {
        let dir = crate::scratch::dir(&format!("themes-{tag}"));
        for (path, text) in files {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        (
            app_from(
                crate::config::load_from(None, None, Some(src)).unwrap(),
                Some(&dir),
            ),
            dir,
        )
    }

    fn app_from(config: crate::config::Config, dir: Option<&Path>) -> App {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut a = App::new(config, tx, 80, 24);
        a.layouts_dir = None;
        a.config_dir = dir.map(Path::to_path_buf);
        a
    }

    const SUMI: (&str, &str) = ("themes/sumi.toml", "[colors]\ntoast_bg = \"#123456\"\n");
    const BROKEN: (&str, &str) = ("themes/broken.toml", "inherits = \"nowhere\"\n");

    fn rows(a: &App) -> Vec<(String, String, bool)> {
        a.picker
            .as_ref()
            .unwrap()
            .visible()
            .iter()
            .map(|it| (it.label.clone(), it.detail.clone(), it.current))
            .collect()
    }

    fn select(a: &mut App, name: &str) {
        let p = a.picker.as_mut().unwrap();
        p.selected = p.visible().iter().position(|it| it.label == name).unwrap();
    }

    fn saved(dir: &Path) -> toml::Table {
        crate::config::read_settings_file(&dir.join(crate::config::SETTINGS_FILE))
            .unwrap()
            .set
    }

    #[test]
    fn the_picker_lists_the_themes_in_its_config_directory() {
        let (mut a, _dir) = app_in("list", &[SUMI, BROKEN], "");
        a.open_theme_picker();
        let listed = rows(&a);
        let labels: Vec<&str> = listed.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(labels, ["default", "broken", "sumi"]);
        assert!(
            listed[0].2 && !listed[2].2,
            "the theme in use is marked: {listed:?}"
        );
        assert!(
            listed[1].1.starts_with("✗ ") && listed[1].1.contains("nowhere"),
            "{listed:?}"
        );
        assert_eq!(
            listed[2].1, "",
            "sumi loads and lacks no role the bar names"
        );

        let mut a = app_from(crate::config::load_from(None, None, None).unwrap(), None);
        a.open_theme_picker();
        assert_eq!(
            rows(&a).iter().map(|r| r.0.clone()).collect::<Vec<_>>(),
            ["default"],
            "no config directory: the built-in only"
        );
    }

    #[test]
    fn moving_onto_a_theme_shows_it_and_closing_puts_the_old_one_back() {
        let (mut a, _dir) = app_in("preview", &[SUMI], "");
        let before = a.config.theme.clone();
        a.open_theme_picker();
        select(&mut a, "sumi");
        a.preview_theme();
        assert_eq!(
            a.config.theme,
            a.theme_over("sumi").unwrap(),
            "shown as it is reached"
        );
        assert_ne!(a.config.theme, before);
        a.picker = None;
        a.end_theme_preview();
        assert_eq!(a.config.theme, before, "put back");
        assert_eq!(a.config.settings.theme, "default");
        assert!(
            !_dir.join(crate::config::SETTINGS_FILE).exists(),
            "nothing written"
        );
    }

    #[test]
    fn a_theme_shown_or_chosen_keeps_the_theme_keys_of_the_profile_in_use() {
        use crate::theme::BarPosition;
        let top = ("themes/top.toml", "[bar]\nposition = \"top\"\n");
        let src = r#"ranma.profile("main", { theme = { bar = { position = "bottom" } } })"#;
        let (mut a, _dir) = app_in("profile-keys", &[top], src);
        a.run_action("profile main".parse().unwrap());
        a.open_theme_picker();
        select(&mut a, "top");
        a.preview_theme();
        assert_eq!(a.config.theme.name, "top");
        assert_eq!(a.config.theme.bar.position, BarPosition::Bottom);
        a.choose_theme("top".into());
        assert_eq!(a.config.theme.bar.position, BarPosition::Bottom);
    }

    #[test]
    fn choosing_a_theme_writes_it_to_settings_toml_in_the_config_directory() {
        let src = r#"
            seen = {}
            ranma.on("option_change", function(e)
              seen[#seen + 1] = e.key .. "=" .. tostring(e.value) .. "<" .. tostring(e.previous)
                .. (e.saved and " saved" or "")
            end)
        "#;
        let settings = ("settings.toml", "[set]\nmouse = \"hover\"\n");
        let (mut a, dir) = app_in("choose", &[SUMI, settings], src);
        a.open_theme_picker();
        a.choose_theme("sumi".into());
        assert_eq!(a.config.settings.theme, "sumi");
        assert_eq!(a.config.theme, a.theme_over("sumi").unwrap());
        let set = saved(&dir);
        assert_eq!(set.get("theme").and_then(|v| v.as_str()), Some("sumi"));
        assert_eq!(
            set.get("mouse").and_then(|v| v.as_str()),
            Some("hover"),
            "what the file held is kept"
        );
        assert_eq!(
            a.config.values.borrow().layers.panel_set,
            set,
            "and in force"
        );
        assert!(a.theme_preview.is_none());
        let t: mlua::Table = a.config.lua.globals().get("seen").unwrap();
        let seen: Vec<String> = t.sequence_values::<String>().map(|v| v.unwrap()).collect();
        assert_eq!(seen, ["theme=sumi<default saved"]);

        // A config directory not made yet is made.
        let dir = crate::scratch::dir("themes-fresh").join("ranma");
        let mut a = app_from(
            crate::config::load_from(None, None, None).unwrap(),
            Some(&dir),
        );
        a.choose_theme("default".into());
        assert_eq!(
            saved(&dir).get("theme").and_then(|v| v.as_str()),
            Some("default")
        );
    }

    #[test]
    fn a_theme_that_does_not_load_or_cannot_be_saved_says_why() {
        let (mut a, dir) = app_in("fail", &[SUMI, BROKEN], "");
        let before = a.config.theme.clone();
        a.choose_theme("broken".into());
        assert!(
            a.status
                .as_deref()
                .is_some_and(|s| s.starts_with("theme broken: ")),
            "{:?}",
            a.status
        );
        assert_eq!(
            (&a.config.theme, a.config.settings.theme.as_str()),
            (&before, "default")
        );
        assert!(
            !dir.join(crate::config::SETTINGS_FILE).exists(),
            "nothing written"
        );

        std::fs::write(dir.join(crate::config::SETTINGS_FILE), "[nonsense]\n").unwrap();
        a.choose_theme("sumi".into());
        assert!(
            a.status
                .as_deref()
                .is_some_and(|s| s.starts_with("saving the theme: ")),
            "{:?}",
            a.status
        );
        assert_eq!(a.config.settings.theme, "sumi", "shown, though not saved");

        let mut a = app_from(crate::config::load_from(None, None, None).unwrap(), None);
        a.choose_theme("default".into());
        assert_eq!(
            a.status.as_deref(),
            Some("no config directory to save settings.toml in")
        );
    }

    #[test]
    fn a_theme_the_profile_in_use_overrides_is_saved_and_said_to_wait() {
        let src = r#"ranma.profile("p", { theme = { base = "default" } })"#;
        let dir = crate::scratch::dir("themes-profile");
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(dir.join(SUMI.0), SUMI.1).unwrap();
        let mut cfg = crate::config::load_from_as(None, None, Some(src), Some("p")).unwrap();
        cfg.use_profile(Some("p")).unwrap();
        let mut a = app_from(cfg, Some(&dir));
        a.choose_theme("sumi".into());
        assert_eq!(
            saved(&dir).get("theme").and_then(|v| v.as_str()),
            Some("sumi")
        );
        let toasts: Vec<String> = a
            .toast_layout()
            .iter()
            .map(|(t, _, _)| t.text.clone())
            .collect();
        assert!(
            toasts.contains(
                &"profile p sets theme to default; sumi is saved but won't take while p is in use"
                    .to_string()
            ),
            "{toasts:?}"
        );
    }

    #[test]
    fn a_theme_lacking_roles_says_so_on_its_row() {
        assert_eq!(missing_detail(&[]), "");
        let missing = [
            ("time".to_string(), vec!["clock".to_string()]),
            ("where".to_string(), vec!["title".to_string()]),
        ];
        assert_eq!(
            missing_detail(&missing),
            "no `[roles.time]`, `[roles.where]`: drawn as normal"
        );
    }
}
