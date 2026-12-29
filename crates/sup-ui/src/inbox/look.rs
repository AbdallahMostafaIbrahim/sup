//! Appearance on the inbox side: the palette in every window, density
//! and text size, pane widths, wallpapers and theme files. The model lives
//! in src/appearance.rs.

use super::{Inbox, list};
use crate::{
    App, Density, Looks, Swatch, Theme,
    appearance::{self, ACCENTS, Appearance, DIM_MAX, GRADIENTS, Mode, SOLIDS, Wall, system_light},
};
use slint::{ComponentHandle, Image, TimerMode};
use std::{cell::RefCell, collections::HashMap, time::Duration};

thread_local! {
    /// Custom wallpaper pictures by path, so switching chats does not
    /// decode them again.
    static PICTURES: RefCell<HashMap<String, Image>> = RefCell::new(HashMap::new());
}

fn picture(path: &str) -> Option<Image> {
    PICTURES.with(|p| {
        let mut p = p.borrow_mut();
        if let Some(i) = p.get(path) {
            return Some(i.clone());
        }
        let image = Image::load_from_path(std::path::Path::new(path)).ok()?;
        if p.len() >= 4 {
            p.clear();
        }
        p.insert(path.into(), image.clone());
        Some(image)
    })
}

/// A color as markup writes it.
fn hex(c: slint::Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue())
}

impl Inbox {
    /// A chat's key for favorites, folders and wallpapers: its address,
    /// or `local:<name>` for a demo chat.
    pub fn chat_tag(&self, i: usize) -> String {
        let c = self.chats[i].borrow();
        if c.jid.is_empty() {
            format!("local:{}", c.name)
        } else {
            c.jid.clone()
        }
    }

    pub(super) fn load_looks(&mut self, app: &App, values: &[(String, String)]) {
        if values
            .iter()
            .any(|(k, _)| k.starts_with(appearance::PREFIX))
        {
            self.look = Appearance::load(values);
        }
        if values.iter().any(|(k, _)| k.starts_with("folders.")) {
            let mut folders = crate::folders::Folders::load(values);
            folders.carry_synced(&self.folders);
            self.folders = folders;
        }
        self.apply_look(app);
        self.render(app);
    }

    /// Push the whole appearance into the window: colors, density, text
    /// size, pane widths and wallpapers.
    pub fn apply_look(&mut self, app: &App) {
        self.system_light = system_light();
        let palette = self.look.palette(self.system_light);
        // Fills change with the theme in one frame. Their hover fades come
        // back a moment later.
        let motion = app.global::<crate::Motion>();
        motion.set_recolor(true);
        let weak = app.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(60), move || {
            if let Some(app) = weak.upgrade() {
                app.global::<crate::Motion>().set_recolor(false);
            }
        });
        palette.apply(&app.global::<Theme>());
        for w in &self.windows {
            palette.apply(&w.window.global::<Theme>());
        }
        if crate::compose::set_inks(crate::compose::Inks {
            accent: hex(palette.mint),
            quote: hex(palette.text_soft),
            found: hex(palette.warn_ink),
        }) {
            self.history.changed_all();
            self.split.changed_all();
            for w in &self.windows {
                w.view.changed_all();
            }
        }
        let d = app.global::<Density>();
        d.set_level(self.look.density as i32);
        d.set_scale(self.look.scale as f32 / 100.0);
        app.set_side_pref(self.look.side as f32);
        app.set_details_pref(self.look.details as f32);
        app.set_compact_pref(self.look.compact);
        self.render_wall(app);
        self.render_looks(app);
        self.watch_system_theme(app);
    }

    /// While Sup follows Windows, check its theme every few seconds.
    fn watch_system_theme(&self, app: &App) {
        if self.look.mode != Mode::System {
            self.look_timer.stop();
            return;
        }
        if self.look_timer.running() {
            return;
        }
        let (me, weak) = (self.me.clone(), app.as_weak());
        self.look_timer
            .start(TimerMode::Repeated, Duration::from_secs(3), move || {
                let (Some(state), Some(app)) = (me.upgrade(), weak.upgrade()) else {
                    return;
                };
                let Ok(mut s) = state.try_borrow_mut() else {
                    return;
                };
                if system_light() != s.system_light {
                    s.apply_look(&app);
                }
            });
    }

    /// A wallpaper as the Slint struct, in the active theme's tones.
    pub(super) fn wall_value(&self, wall: &Wall) -> crate::Wall {
        let light = self.look.is_light(self.system_light);
        let (a, b) = wall.colors(light);
        match wall {
            Wall::Image { path, dim } => match picture(path) {
                Some(image) => crate::Wall {
                    kind: "image".into(),
                    a,
                    b,
                    picture: image,
                    dim: *dim as f32 / 100.0,
                },
                // A moved or deleted picture falls back to the doodle.
                None => crate::Wall {
                    kind: "doodle".into(),
                    ..Default::default()
                },
            },
            _ => crate::Wall {
                kind: wall.kind().into(),
                a,
                b,
                picture: Image::default(),
                dim: 0.0,
            },
        }
    }

    pub(super) fn render_wall(&self, app: &App) {
        let key = self.chat_tag(self.current);
        app.set_wall(self.wall_value(self.look.wall_for(&key)));
        let split = match self.split_chat() {
            Some(c) => self.look.wall_for(&self.chat_tag(c)).clone(),
            None => self.look.wall.clone(),
        };
        app.set_split_wall(self.wall_value(&split));
        for w in &self.windows {
            let wall = self.look.wall_for(&self.chat_tag(w.chat));
            w.window.set_wall(self.wall_value(wall));
        }
    }

    /// The Appearance section of settings.
    pub(super) fn render_looks(&self, app: &App) {
        let l = app.global::<Looks>();
        let light = self.look.is_light(self.system_light);
        l.set_mode(self.look.mode.id().into());
        l.set_accent(self.look.accent as i32);
        l.set_accents(list(
            ACCENTS
                .iter()
                .map(|a| Swatch {
                    id: a.id.into(),
                    label: a.label.into(),
                    kind: "accent".into(),
                    a: a.swatch(false),
                    b: a.swatch(true),
                })
                .collect(),
        ));
        let mut walls = vec![Swatch {
            id: "doodle".into(),
            label: "Doodle".into(),
            kind: "doodle".into(),
            a: if light {
                slint::Color::from_rgb_u8(0xec, 0xef, 0xf0)
            } else {
                slint::Color::from_rgb_u8(0x10, 0x14, 0x17)
            },
            b: Default::default(),
        }];
        for (presets, kind) in [(&SOLIDS[..], "solid"), (&GRADIENTS[..], "gradient")] {
            for p in presets {
                let w = if kind == "solid" {
                    Wall::Solid(p.id)
                } else {
                    Wall::Gradient(p.id)
                };
                let (a, b) = w.colors(light);
                walls.push(Swatch {
                    id: w.encode().into(),
                    label: p.label.into(),
                    kind: kind.into(),
                    a,
                    b,
                });
            }
        }
        walls.push(Swatch {
            id: "image".into(),
            label: "Your picture".into(),
            kind: "image".into(),
            a: Default::default(),
            b: Default::default(),
        });
        let key = self.chat_tag(self.current);
        let shown = if self.look_per_chat {
            self.look.wall_for(&key)
        } else {
            &self.look.wall
        };
        let id = match shown {
            Wall::Image { .. } => "image".to_string(),
            w => w.encode(),
        };
        l.set_wall_at(walls.iter().position(|w| w.id == id).unwrap_or(0) as i32);
        l.set_walls(list(walls));
        l.set_wall(id.into());
        l.set_dim(match shown {
            Wall::Image { dim, .. } => *dim as i32,
            _ => 30,
        });
        l.set_per_chat(self.look_per_chat);
        l.set_chat_name(self.chats[self.current].borrow().name.as_str().into());
        l.set_chat_own(self.look.walls.contains_key(&key));
        l.set_density(self.look.density as i32);
        l.set_scale(self.look.scale as i32);
        l.set_compact(self.look.compact);
        l.set_custom_colors(!self.look.colors.is_empty());
        l.set_custom_panes(self.look.side > 0 || self.look.details > 0);
    }

    /// Save what changed since `old` and redraw.
    fn commit_look(&mut self, app: &App, old: Appearance) {
        for (key, value) in self.look.changes(&old) {
            self.save_state(&key, value);
        }
        self.apply_look(app);
    }

    /// One text size step: 1 bigger, -1 smaller, 0 back to 100%.
    pub fn zoom(&mut self, app: &App, delta: i32) {
        let old = self.look.clone();
        self.look.step_scale(delta);
        if self.look.scale != old.scale {
            self.commit_look(app, old);
        }
        self.notify(app, &format!("Text size {}%", self.look.scale));
    }

    /// A pane divider moved, collapsed or reset. See `App.layout-changed`.
    pub fn layout_changed(&mut self, app: &App, what: &str, width: f32) {
        let old = self.look.clone();
        let w = width.round().max(0.0) as u32;
        match what {
            "side" => {
                self.look.side = w.clamp(appearance::SIDE_MIN, appearance::SIDE_MAX);
                self.look.compact = false;
            }
            "details" => {
                self.look.details = w.clamp(appearance::DETAILS_MIN, appearance::DETAILS_MAX)
            }
            "compact" => self.look.compact = app.get_compact_pref(),
            "reset-side" => {
                self.look.side = 0;
                self.look.compact = false;
            }
            "reset-details" => self.look.details = 0,
            _ => return,
        }
        self.commit_look(app, old);
    }

    /// A control in the Appearance section. See `Looks.set`.
    pub fn appearance_set(&mut self, app: &App, key: &str, value: &str) {
        let old = self.look.clone();
        let chat = self.chat_tag(self.current);
        match key {
            "mode" => {
                if let Some(m) = Mode::parse(value) {
                    self.look.mode = m;
                }
            }
            "accent" => {
                if let Ok(i) = value.parse::<usize>() {
                    self.look.accent = i.min(ACCENTS.len() - 1);
                }
            }
            "density" => self.look.density = value.parse::<u8>().unwrap_or(0).min(2),
            "scale" => self.look.step_scale(if value == "+" { 1 } else { -1 }),
            "compact" => self.look.compact = value == "on",
            "per-chat" => {
                self.look_per_chat = value == "on";
                self.render_looks(app);
                return;
            }
            "wall" => {
                let wall = if value == "image" {
                    let dim = match self.scoped_wall(&chat) {
                        Wall::Image { dim, .. } => dim,
                        _ => 30,
                    };
                    let Some(path) = rfd::FileDialog::new()
                        .set_title("Choose a wallpaper picture")
                        .add_filter("Pictures", &["png", "jpg", "jpeg", "webp"])
                        .pick_file()
                    else {
                        return;
                    };
                    let path = path.to_string_lossy().to_string();
                    if picture(&path).is_none() {
                        self.notify(app, "Sup could not open that picture");
                        return;
                    }
                    Wall::Image { path, dim }
                } else {
                    let Some(w) = Wall::decode(value) else { return };
                    w
                };
                self.set_scoped_wall(&chat, wall);
            }
            "dim" => {
                if let Wall::Image { path, dim } = self.scoped_wall(&chat) {
                    let dim = if value == "+" {
                        (dim + 10).min(DIM_MAX)
                    } else {
                        dim.saturating_sub(10)
                    };
                    self.set_scoped_wall(&chat, Wall::Image { path, dim });
                }
            }
            "wall-default" => {
                self.look.walls.remove(&chat);
            }
            "reset-panes" => {
                self.look.side = 0;
                self.look.details = 0;
            }
            "reset-colors" => self.look.colors.clear(),
            "export" => return self.export_theme(app),
            "import" => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Import a Sup theme")
                    .add_filter("Theme", &["json"])
                    .pick_file()
                {
                    self.import_theme(app, &path);
                }
                return;
            }
            "emoji-font" => {
                let Some(path) = rfd::FileDialog::new()
                    .set_title("Choose an emoji font")
                    .add_filter("Font", &["ttf", "otf"])
                    .pick_file()
                else {
                    return;
                };
                match crate::fonts::set_own(&path) {
                    Ok(()) => self.emoji_font_changed(app),
                    Err(e) => self.notify(app, e),
                }
                return;
            }
            "emoji-reset" => {
                if crate::fonts::clear_own() {
                    self.emoji_font_changed(app);
                }
                return;
            }
            _ => return,
        }
        self.commit_look(app, old);
    }

    fn emoji_font_changed(&self, app: &App) {
        let looks = app.global::<crate::Looks>();
        looks.set_own_emoji(crate::fonts::own());
        looks.set_emoji_restart(true);
    }

    /// The wallpaper the settings act on: the open chat's or the default.
    fn scoped_wall(&self, chat: &str) -> Wall {
        if self.look_per_chat {
            self.look.wall_for(chat).clone()
        } else {
            self.look.wall.clone()
        }
    }

    fn set_scoped_wall(&mut self, chat: &str, wall: Wall) {
        if self.look_per_chat {
            self.look.walls.insert(chat.into(), wall);
        } else {
            self.look.wall = wall;
        }
    }

    fn export_theme(&self, app: &App) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export the theme")
            .set_file_name("Sup theme.json")
            .add_filter("Theme", &["json"])
            .save_file()
        else {
            return;
        };
        let palette = self.look.palette(self.system_light);
        let name = format!(
            "Sup {} {}",
            if palette.light { "light" } else { "dark" },
            ACCENTS[self.look.accent].label
        );
        let text = palette.to_json(&name, ACCENTS[self.look.accent].id);
        match std::fs::write(&path, text) {
            Ok(()) => self.notify(app, "Theme exported"),
            Err(_) => self.notify(app, "Sup could not save the theme there"),
        }
    }

    /// Load a theme file. The base theme replaces Follow Windows, so the
    /// imported colors keep the base they were made for.
    pub fn import_theme(&mut self, app: &App, path: &std::path::Path) {
        let text = match std::fs::read_to_string(path) {
            Ok(t) if t.len() < 256 * 1024 => t,
            _ => return self.notify(app, "Sup could not read that file"),
        };
        match appearance::import(&text) {
            Ok(t) => {
                let old = self.look.clone();
                self.look.mode = if t.light { Mode::Light } else { Mode::Dark };
                self.look.accent = t.accent;
                self.look.colors = t.colors;
                self.commit_look(app, old);
                let name = if t.name.is_empty() {
                    "the theme".to_string()
                } else {
                    format!("“{}”", t.name)
                };
                self.notify(app, &format!("Imported {name}"));
            }
            Err(e) => self.notify(app, &e),
        }
    }

    /// The current theme as JSON, for tests and the export.
    pub fn theme_json(&self) -> String {
        let p = self.look.palette(self.system_light);
        p.to_json("Sup", ACCENTS[self.look.accent].id)
    }
}
