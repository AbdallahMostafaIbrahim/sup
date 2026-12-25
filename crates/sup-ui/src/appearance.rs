//! Themes, accents, wallpapers, density and text size. Rust owns the
//! palette and pushes every color into the `Theme` global, so the light
//! theme, accents and imported themes share one path. Values persist as UI
//! state under `appearance.`.

use slint::Color;
use std::collections::BTreeMap;

pub const PREFIX: &str = "appearance.";
const WALL_PREFIX: &str = "appearance.wall.";

/// Text size steps, in percent.
pub const SCALES: [u8; 5] = [90, 100, 110, 120, 130];
/// The chat list width can run between these, in logical pixels.
pub const SIDE_MIN: u32 = 240;
pub const SIDE_MAX: u32 = 520;
pub const DETAILS_MIN: u32 = 320;
pub const DETAILS_MAX: u32 = 560;
/// The darkest a custom wallpaper can be dimmed, in percent.
pub const DIM_MAX: u8 = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
    /// Follow the app mode in Windows settings.
    System,
}

impl Mode {
    pub fn id(self) -> &'static str {
        match self {
            Mode::Dark => "dark",
            Mode::Light => "light",
            Mode::System => "system",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "dark" => Some(Mode::Dark),
            "light" => Some(Mode::Light),
            "system" => Some(Mode::System),
            _ => None,
        }
    }
}

/// An accent color. Dark surfaces take the bright tone, light surfaces a
/// deep one that reads as text on white. `out` is the own-message bubble.
pub struct Accent {
    pub id: &'static str,
    pub label: &'static str,
    dark: u32,
    dark_out: u32,
    light: u32,
    light_out: u32,
}

pub const ACCENTS: [Accent; 6] = [
    Accent {
        id: "mint",
        label: "Mint",
        dark: 0x62dfb9,
        dark_out: 0x174c41,
        light: 0x0a7356,
        light_out: 0xd5f3e6,
    },
    Accent {
        id: "sky",
        label: "Sky",
        dark: 0x6cb8ff,
        dark_out: 0x1b3a5c,
        light: 0x1361b5,
        light_out: 0xdcebfd,
    },
    Accent {
        id: "violet",
        label: "Violet",
        dark: 0xb4a0ff,
        dark_out: 0x362d66,
        light: 0x6340d4,
        light_out: 0xebe5ff,
    },
    Accent {
        id: "amber",
        label: "Amber",
        dark: 0xf2b85a,
        dark_out: 0x4a3816,
        light: 0x8a4f00,
        light_out: 0xfbeed0,
    },
    Accent {
        id: "rose",
        label: "Rose",
        dark: 0xff8fb0,
        dark_out: 0x55243a,
        light: 0xb3225a,
        light_out: 0xfde2eb,
    },
    Accent {
        id: "coral",
        label: "Coral",
        dark: 0xff9b7a,
        dark_out: 0x54301f,
        light: 0xad421b,
        light_out: 0xfde5d9,
    },
];

impl Accent {
    /// The swatch shown in settings, in the tone of the active theme.
    pub fn swatch(&self, light: bool) -> Color {
        rgb(if light { self.light } else { self.dark })
    }
}

/// Wallpaper presets: a dark and a light tone of each, so a choice
/// survives a theme change.
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    dark: (u32, u32),
    light: (u32, u32),
}

pub const SOLIDS: [Preset; 6] = [
    Preset {
        id: "mist",
        label: "Mist",
        dark: (0x12181b, 0),
        light: (0xe8edeb, 0),
    },
    Preset {
        id: "sage",
        label: "Sage",
        dark: (0x13201b, 0),
        light: (0xdfeae2, 0),
    },
    Preset {
        id: "sky",
        label: "Sky",
        dark: (0x121b26, 0),
        light: (0xdde8f2, 0),
    },
    Preset {
        id: "sand",
        label: "Sand",
        dark: (0x1e1b16, 0),
        light: (0xf0e9dc, 0),
    },
    Preset {
        id: "blush",
        label: "Blush",
        dark: (0x211a1e, 0),
        light: (0xf2e4e8, 0),
    },
    Preset {
        id: "graphite",
        label: "Graphite",
        dark: (0x0b0e10, 0),
        light: (0xd9dedc, 0),
    },
];

pub const GRADIENTS: [Preset; 4] = [
    Preset {
        id: "lagoon",
        label: "Lagoon",
        dark: (0x0f2626, 0x131d36),
        light: (0xd8f0e7, 0xdbe6f8),
    },
    Preset {
        id: "dawn",
        label: "Dawn",
        dark: (0x2a2026, 0x1b1f33),
        light: (0xfbe6d8, 0xe2e2f8),
    },
    Preset {
        id: "dusk",
        label: "Dusk",
        dark: (0x271c2c, 0x14202c),
        light: (0xf4dee7, 0xe2def5),
    },
    Preset {
        id: "meadow",
        label: "Meadow",
        dark: (0x16261a, 0x0f2122),
        light: (0xe4f1d8, 0xd4ede6),
    },
];

#[derive(Clone, Debug, PartialEq)]
pub enum Wall {
    Doodle,
    Solid(&'static str),
    Gradient(&'static str),
    /// A picture from disk, dimmed by `dim` percent.
    Image {
        path: String,
        dim: u8,
    },
}

impl Wall {
    pub fn encode(&self) -> String {
        match self {
            Wall::Doodle => "doodle".into(),
            Wall::Solid(id) => format!("solid:{id}"),
            Wall::Gradient(id) => format!("gradient:{id}"),
            Wall::Image { path, dim } => format!("image:{dim}:{path}"),
        }
    }

    pub fn decode(s: &str) -> Option<Self> {
        let (kind, rest) = s.split_once(':').unwrap_or((s, ""));
        match kind {
            "doodle" => Some(Wall::Doodle),
            "solid" => SOLIDS
                .iter()
                .find(|p| p.id == rest)
                .map(|p| Wall::Solid(p.id)),
            "gradient" => GRADIENTS
                .iter()
                .find(|p| p.id == rest)
                .map(|p| Wall::Gradient(p.id)),
            "image" => {
                let (dim, path) = rest.split_once(':')?;
                let dim: u8 = dim.parse().ok()?;
                (!path.is_empty()).then(|| Wall::Image {
                    path: path.into(),
                    dim: dim.min(DIM_MAX),
                })
            }
            _ => None,
        }
    }

    /// The two colors this wallpaper draws with in a theme.
    pub fn colors(&self, light: bool) -> (Color, Color) {
        let find = |list: &[Preset], id: &str| {
            list.iter()
                .find(|p| p.id == id)
                .map(|p| if light { p.light } else { p.dark })
                .unwrap_or((0, 0))
        };
        let (a, b) = match self {
            Wall::Solid(id) => find(&SOLIDS, id),
            Wall::Gradient(id) => find(&GRADIENTS, id),
            _ => (0, 0),
        };
        (rgb(a), rgb(b))
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Wall::Doodle => "doodle",
            Wall::Solid(_) => "solid",
            Wall::Gradient(_) => "gradient",
            Wall::Image { .. } => "image",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    pub mode: Mode,
    /// Index into [`ACCENTS`].
    pub accent: usize,
    /// 0 comfortable, 1 compact, 2 dense.
    pub density: u8,
    /// Text size in percent, one of [`SCALES`].
    pub scale: u8,
    /// The wallpaper for every chat without its own.
    pub wall: Wall,
    /// Wallpapers for single chats, by chat key.
    pub walls: BTreeMap<String, Wall>,
    /// The chat list and details widths. Zero follows the window.
    pub side: u32,
    pub details: u32,
    /// Show the chat list as avatars only.
    pub compact: bool,
    /// Colors from an imported theme, on top of the palette.
    pub colors: Vec<(String, Color)>,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: Mode::Dark,
            accent: 0,
            density: 0,
            scale: 100,
            wall: Wall::Doodle,
            walls: BTreeMap::new(),
            side: 0,
            details: 0,
            compact: false,
            colors: vec![],
        }
    }
}

impl Appearance {
    /// Read saved values. Unknown keys and bad values keep the defaults.
    pub fn load(values: &[(String, String)]) -> Self {
        let mut a = Self::default();
        for (key, value) in values {
            if let Some(chat) = key.strip_prefix(WALL_PREFIX) {
                if let Some(w) = Wall::decode(value) {
                    a.walls.insert(chat.into(), w);
                }
                continue;
            }
            let Some(name) = key.strip_prefix(PREFIX) else {
                continue;
            };
            match name {
                "mode" => a.mode = Mode::parse(value).unwrap_or(Mode::Dark),
                "accent" => a.accent = ACCENTS.iter().position(|x| x.id == value).unwrap_or(0),
                "density" => a.density = value.parse::<u8>().unwrap_or(0).min(2),
                "scale" => {
                    a.scale = value
                        .parse::<u8>()
                        .ok()
                        .filter(|s| SCALES.contains(s))
                        .unwrap_or(100)
                }
                "wall" => a.wall = Wall::decode(value).unwrap_or(Wall::Doodle),
                "side" => a.side = clamp_width(value.parse().unwrap_or(0), SIDE_MIN, SIDE_MAX),
                "details" => {
                    a.details = clamp_width(value.parse().unwrap_or(0), DETAILS_MIN, DETAILS_MAX)
                }
                "compact" => a.compact = value == "on",
                "colors" => a.colors = decode_colors(value),
                _ => {}
            }
        }
        a
    }

    fn pairs(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = [
            ("mode", self.mode.id().to_string()),
            ("accent", ACCENTS[self.accent].id.to_string()),
            ("density", self.density.to_string()),
            ("scale", self.scale.to_string()),
            ("wall", self.wall.encode()),
            ("side", self.side.to_string()),
            ("details", self.details.to_string()),
            ("compact", if self.compact { "on" } else { "off" }.into()),
            ("colors", encode_colors(&self.colors)),
        ]
        .into_iter()
        .map(|(k, v)| (format!("{PREFIX}{k}"), v))
        .collect();
        v.extend(
            self.walls
                .iter()
                .map(|(k, w)| (format!("{WALL_PREFIX}{k}"), w.encode())),
        );
        v
    }

    /// The saves that turn `old` into `self`. None clears a key.
    pub fn changes(&self, old: &Appearance) -> Vec<(String, Option<String>)> {
        let before = old.pairs();
        let after = self.pairs();
        let mut out: Vec<(String, Option<String>)> = after
            .iter()
            .filter(|p| !before.contains(p))
            .map(|(k, v)| (k.clone(), (!v.is_empty()).then(|| v.clone())))
            .collect();
        out.extend(
            before
                .iter()
                .filter(|(k, _)| !after.iter().any(|(a, _)| a == k))
                .map(|(k, _)| (k.clone(), None)),
        );
        out
    }

    /// Whether the light palette applies now. `system_light` is what
    /// Windows asks apps to use.
    pub fn is_light(&self, system_light: bool) -> bool {
        match self.mode {
            Mode::Dark => false,
            Mode::Light => true,
            Mode::System => system_light,
        }
    }

    pub fn palette(&self, system_light: bool) -> Palette {
        let mut p = Palette::new(self.is_light(system_light), &ACCENTS[self.accent]);
        for (name, color) in &self.colors {
            p.set(name, *color);
        }
        p
    }

    /// The wallpaper a chat shows: its own, or the default.
    pub fn wall_for(&self, chat: &str) -> &Wall {
        self.walls.get(chat).unwrap_or(&self.wall)
    }

    /// One text size step up or down. Zero resets to 100%.
    pub fn step_scale(&mut self, delta: i32) {
        if delta == 0 {
            self.scale = 100;
            return;
        }
        let at = SCALES.iter().position(|s| *s == self.scale).unwrap_or(1) as i32;
        self.scale = SCALES[(at + delta).clamp(0, SCALES.len() as i32 - 1) as usize];
    }
}

fn clamp_width(w: u32, lo: u32, hi: u32) -> u32 {
    if w == 0 { 0 } else { w.clamp(lo, hi) }
}

fn encode_colors(colors: &[(String, Color)]) -> String {
    colors
        .iter()
        .map(|(k, c)| format!("{k}={}", hex(*c)))
        .collect::<Vec<_>>()
        .join(";")
}

fn decode_colors(s: &str) -> Vec<(String, Color)> {
    s.split(';')
        .filter_map(|part| {
            let (k, v) = part.split_once('=')?;
            Palette::NAMES
                .contains(&k)
                .then_some(())
                .and(parse_hex(v))
                .map(|c| (k.to_string(), c))
        })
        .collect()
}

pub fn rgb(v: u32) -> Color {
    Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn rgba(v: u32, alpha: u8) -> Color {
    Color::from_argb_u8(alpha, (v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// `#rrggbb`, or `#rrggbbaa` when not opaque.
pub fn hex(c: Color) -> String {
    if c.alpha() == 255 {
        format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue())
    } else {
        format!(
            "#{:02x}{:02x}{:02x}{:02x}",
            c.red(),
            c.green(),
            c.blue(),
            c.alpha()
        )
    }
}

pub fn parse_hex(s: &str) -> Option<Color> {
    let h = s.trim().strip_prefix('#')?;
    if !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(rgb(v)),
        8 => Some(rgba(v >> 8, v as u8)),
        _ => None,
    }
}

/// `a` mixed into `b`: `t` of `a`, the rest `b`. Opaque.
fn mix(a: Color, b: Color, t: f32) -> Color {
    let m = |x: u8, y: u8| (x as f32 * t + y as f32 * (1.0 - t)).round() as u8;
    Color::from_rgb_u8(
        m(a.red(), b.red()),
        m(a.green(), b.green()),
        m(a.blue(), b.blue()),
    )
}

fn alpha(c: Color, a: u8) -> Color {
    Color::from_argb_u8(a, c.red(), c.green(), c.blue())
}

/// WCAG relative luminance of an opaque color.
pub fn luminance(c: Color) -> f32 {
    let ch = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(c.red()) + 0.7152 * ch(c.green()) + 0.0722 * ch(c.blue())
}

/// WCAG contrast ratio between two opaque colors.
pub fn contrast(a: Color, b: Color) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// `fg` moved toward black or white until it reaches `ratio` on `bg`.
fn readable(fg: Color, bg: Color, ratio: f32) -> Color {
    let toward = if luminance(bg) > 0.4 {
        Color::from_rgb_u8(0, 0, 0)
    } else {
        Color::from_rgb_u8(255, 255, 255)
    };
    let mut c = fg;
    let mut t = 0.0;
    while contrast(c, bg) < ratio && t < 1.0 {
        t += 0.04;
        c = mix(toward, fg, t);
    }
    c
}

/// Every theme token, in the order `Theme` lists them. The macro keeps the
/// struct, the JSON names and the Slint setters in step.
macro_rules! palette {
    ($($field:ident, $setter:ident, $name:literal;)*) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct Palette {
            pub light: bool,
            pub doodle_alpha: f32,
            $(pub $field: Color,)*
        }

        impl Palette {
            pub const NAMES: &'static [&'static str] = &[$($name),*];

            /// Push every token into a window's `Theme` global.
            pub fn apply(&self, theme: &crate::Theme) {
                theme.set_light(self.light);
                theme.set_doodle_alpha(self.doodle_alpha);
                $(theme.$setter(self.$field);)*
            }

            pub fn get(&self, name: &str) -> Option<Color> {
                match name {
                    $($name => Some(self.$field),)*
                    _ => None,
                }
            }

            pub fn set(&mut self, name: &str, color: Color) -> bool {
                match name {
                    $($name => { self.$field = color; true })*
                    _ => false,
                }
            }
        }
    };
}

palette! {
    base, set_base, "base";
    panel, set_panel, "panel";
    line, set_line, "line";
    surface, set_surface, "surface";
    raised, set_raised, "raised";
    hover, set_hover, "hover";
    dialog, set_dialog, "dialog";
    well, set_well, "well";
    text, set_text, "text";
    text_soft, set_text_soft, "text-soft";
    muted, set_muted, "muted";
    icon, set_icon, "icon";
    mint, set_mint, "mint";
    mint_hover, set_mint_hover, "mint-hover";
    bright, set_bright, "bright";
    mint_deep, set_mint_deep, "mint-deep";
    on_accent, set_on_accent, "on-accent";
    outgoing, set_outgoing, "outgoing";
    incoming, set_incoming, "incoming";
    edge, set_edge, "edge";
    edge_soft, set_edge_soft, "edge-soft";
    selected, set_selected, "selected";
    selectable, set_selectable, "selectable";
    wash, set_wash, "wash";
    wash_strong, set_wash_strong, "wash-strong";
    row_hover, set_row_hover, "row-hover";
    row_press, set_row_press, "row-press";
    row_current, set_row_current, "row-current";
    row_selected, set_row_selected, "row-selected";
    menu_hover, set_menu_hover, "menu-hover";
    menu_press, set_menu_press, "menu-press";
    field, set_field, "field";
    field_focus, set_field_focus, "field-focus";
    glow, set_glow, "glow";
    button, set_button, "button";
    button_hover, set_button_hover, "button-hover";
    button_press, set_button_press, "button-press";
    tooltip, set_tooltip, "tooltip";
    tooltip_text, set_tooltip_text, "tooltip-text";
    pill, set_pill, "pill";
    pill_hover, set_pill_hover, "pill-hover";
    inset, set_inset, "inset";
    inset_hover, set_inset_hover, "inset-hover";
    meta_out, set_meta_out, "meta-out";
    ink_out, set_ink_out, "ink-out";
    ink_out_rest, set_ink_out_rest, "ink-out-rest";
    ink_rest, set_ink_rest, "ink-rest";
    link, set_link, "link";
    selection, set_selection, "selection";
    flash, set_flash, "flash";
    chip, set_chip, "chip";
    chip_hover, set_chip_hover, "chip-hover";
    chip_mine, set_chip_mine, "chip-mine";
    track, set_track, "track";
    badge_muted, set_badge_muted, "badge-muted";
    on_badge_muted, set_on_badge_muted, "on-badge-muted";
    read, set_read, "read";
    danger, set_danger, "danger";
    danger_ink, set_danger_ink, "danger-ink";
    warn, set_warn, "warn";
    warn_ink, set_warn_ink, "warn-ink";
    info_ink, set_info_ink, "info-ink";
    draft, set_draft, "draft";
    shadow, set_shadow, "shadow";
    shadow_soft, set_shadow_soft, "shadow-soft";
    scrim, set_scrim, "scrim";
    doodle, set_doodle, "doodle";
}

impl Palette {
    pub fn new(light: bool, accent: &Accent) -> Self {
        if light {
            Self::light(accent)
        } else {
            Self::dark(accent)
        }
    }

    /// The original dark theme. With the mint accent it matches the
    /// defaults in controls.slint.
    fn dark(accent: &Accent) -> Self {
        let a = rgb(accent.dark);
        let out = rgb(accent.dark_out);
        let panel = rgb(0x181d21);
        let mint = accent.id == "mint";
        let pick = |orig: u32, derived: Color| if mint { rgb(orig) } else { derived };
        Self {
            light: false,
            doodle_alpha: 0.045,
            base: rgb(0x101417),
            panel,
            line: rgb(0x2a3238),
            surface: rgb(0x242b31),
            raised: rgb(0x2a333a),
            hover: rgb(0x343d44),
            dialog: rgb(0x242b31),
            well: rgb(0x1d2328),
            text: rgb(0xf2f5f5),
            text_soft: rgb(0xc3cdd3),
            muted: rgb(0xa0acb4),
            icon: rgb(0xb8c5cd),
            mint: a,
            mint_hover: pick(0x8df2d0, mix(rgb(0xffffff), a, 0.3)),
            bright: a,
            mint_deep: pick(0x214a40, mix(a, panel, 0.2)),
            on_accent: pick(0x0f3028, mix(a, rgb(0x000000), 0.2)),
            outgoing: out,
            incoming: rgb(0x232b31),
            edge: rgb(0x455159),
            edge_soft: rgb(0x3d4950),
            selected: alpha(a, 0x1f),
            selectable: rgba(0xffffff, 0x0a),
            wash: rgba(0xffffff, 0x10),
            wash_strong: rgba(0xffffff, 0x1c),
            row_hover: rgb(0x22292f),
            row_press: rgb(0x283037),
            row_current: pick(0x223b37, mix(a, panel, 0.13)),
            row_selected: pick(0x284650, mix(a, panel, 0.24)),
            menu_hover: rgb(0x37434b),
            menu_press: rgb(0x3f4b53),
            field: rgb(0x20272c),
            field_focus: rgb(0x262f35),
            glow: alpha(a, 0x33),
            button: rgb(0x333d45),
            button_hover: rgb(0x3c4850),
            button_press: rgb(0x46535c),
            tooltip: rgb(0x0b0e10),
            tooltip_text: rgb(0xf2f5f5),
            pill: rgb(0x1c2328),
            pill_hover: rgb(0x263036),
            inset: rgba(0x000000, 0x24),
            inset_hover: rgba(0x000000, 0x38),
            meta_out: pick(0xadd2c8, readable(mix(rgb(0xffffff), out, 0.6), out, 4.5)),
            ink_out: pick(0xd7fff1, mix(rgb(0xffffff), a, 0.7)),
            ink_out_rest: pick(0x7fcfb8, mix(a, out, 0.45)),
            ink_rest: rgb(0x8a99a2),
            link: rgb(0x7fd8ff),
            selection: pick(0x3a7d6b, mix(a, rgb(0x101417), 0.42)),
            flash: pick(0x2c5d51, mix(a, rgb(0x101417), 0.3)),
            chip: rgb(0x303a40),
            chip_hover: rgb(0x3a454c),
            chip_mine: pick(0x1f5a4b, mix(a, rgb(0x232b31), 0.3)),
            track: rgb(0x3a454c),
            badge_muted: rgb(0x7d8a92),
            on_badge_muted: rgb(0x10161a),
            read: rgb(0x53bdeb),
            danger: rgb(0xff6b6b),
            danger_ink: rgb(0xff8a8a),
            warn: rgb(0x3a301c),
            warn_ink: rgb(0xe9bf6b),
            info_ink: rgb(0x8fb6ff),
            draft: rgb(0xf0717e),
            shadow: rgba(0x000000, 0x88),
            shadow_soft: rgba(0x000000, 0x55),
            scrim: rgba(0x000000, 0x90),
            doodle: rgb(0xffffff),
        }
    }

    /// The light theme. Built for light surfaces rather than inverted:
    /// white panels on a cool gray window, a deep accent that reads as
    /// text, soft shadows instead of borders where depth matters.
    fn light(accent: &Accent) -> Self {
        let a = rgb(accent.light);
        let out = rgb(accent.light_out);
        let white = rgb(0xffffff);
        Self {
            light: true,
            doodle_alpha: 0.05,
            base: rgb(0xeceff0),
            panel: white,
            line: rgb(0xe1e6e5),
            surface: rgb(0xf1f4f3),
            raised: white,
            hover: rgb(0xe7ebea),
            dialog: white,
            well: rgb(0xf3f5f5),
            text: rgb(0x111b21),
            text_soft: rgb(0x3a4950),
            muted: rgb(0x5a6870),
            icon: rgb(0x52626a),
            mint: a,
            mint_hover: mix(rgb(0x000000), a, 0.16),
            bright: rgb(accent.dark),
            mint_deep: mix(a, white, 0.12),
            on_accent: white,
            outgoing: out,
            incoming: white,
            edge: rgb(0xd2d9d7),
            edge_soft: rgb(0xe2e7e6),
            selected: alpha(a, 0x17),
            selectable: rgba(0x0b1f19, 0x08),
            wash: rgba(0x0b1f19, 0x0b),
            wash_strong: rgba(0x0b1f19, 0x14),
            row_hover: rgb(0xf3f5f5),
            row_press: rgb(0xe9edec),
            row_current: mix(a, white, 0.09),
            row_selected: mix(a, white, 0.15),
            menu_hover: rgb(0xeef1f1),
            menu_press: rgb(0xe3e8e7),
            field: white,
            field_focus: white,
            glow: alpha(a, 0x2e),
            button: rgb(0xe4e9e8),
            button_hover: rgb(0xd9e0de),
            button_press: rgb(0xcdd6d3),
            tooltip: rgb(0x1f2a30),
            tooltip_text: rgb(0xf5f7f7),
            pill: white,
            pill_hover: rgb(0xf3f5f5),
            inset: rgba(0x0b1f19, 0x0d),
            inset_hover: rgba(0x0b1f19, 0x17),
            meta_out: readable(mix(a, rgb(0x55635f), 0.35), out, 4.5),
            ink_out: a,
            ink_out_rest: mix(a, out, 0.35),
            ink_rest: rgb(0xb5bfc3),
            link: rgb(0x0a5fae),
            selection: mix(a, white, 0.26),
            flash: mix(a, white, 0.2),
            chip: white,
            chip_hover: rgb(0xeef1f1),
            chip_mine: mix(a, white, 0.14),
            track: rgb(0xc2cbc8),
            badge_muted: rgb(0x687680),
            on_badge_muted: white,
            read: rgb(0x1a84cc),
            danger: rgb(0xd63a3a),
            danger_ink: rgb(0xc12d2d),
            warn: rgb(0xfcf0d8),
            warn_ink: rgb(0x825000),
            info_ink: rgb(0x2b5ec4),
            draft: rgb(0xc4304a),
            shadow: rgba(0x0e2019, 0x30),
            shadow_soft: rgba(0x0e2019, 0x1a),
            scrim: rgba(0x0f1a16, 0x55),
            doodle: rgb(0x0d3a2d),
        }
    }

    /// The theme as a JSON file: its name, base theme, accent and every
    /// color.
    pub fn to_json(&self, name: &str, accent: &str) -> String {
        let mut out = String::from("{\n");
        out.push_str(&format!(
            "  \"sup-theme\": 1,\n  \"name\": {},\n",
            quote(name)
        ));
        out.push_str(&format!(
            "  \"base\": \"{}\",\n  \"accent\": \"{accent}\",\n  \"colors\": {{\n",
            if self.light { "light" } else { "dark" }
        ));
        let rows: Vec<String> = Self::NAMES
            .iter()
            .map(|n| format!("    \"{n}\": \"{}\"", hex(self.get(n).unwrap_or_default())))
            .collect();
        out.push_str(&rows.join(",\n"));
        out.push_str("\n  }\n}\n");
        out
    }
}

/// A theme read from JSON: the base theme, the accent and the colors that
/// differ from that base.
#[derive(Debug, PartialEq)]
pub struct Imported {
    pub name: String,
    pub light: bool,
    pub accent: usize,
    pub colors: Vec<(String, Color)>,
}

/// Read a theme file. Unknown keys are ignored; colors must be hex.
pub fn import(text: &str) -> Result<Imported, String> {
    let value = json::parse(text).map_err(|e| format!("Not a theme file: {e}"))?;
    let json::Value::Obj(top) = value else {
        return Err("Not a theme file".into());
    };
    let field = |k: &str| top.iter().find(|(n, _)| n == k).map(|(_, v)| v);
    let text = |k: &str| match field(k) {
        Some(json::Value::Str(s)) => Some(s.clone()),
        _ => None,
    };
    let light = match text("base").as_deref() {
        Some("light") => true,
        Some("dark") | None => false,
        Some(other) => return Err(format!("Unknown base theme “{other}”")),
    };
    let accent = text("accent")
        .and_then(|id| ACCENTS.iter().position(|a| a.id == id))
        .unwrap_or(0);
    let base = Palette::new(light, &ACCENTS[accent]);
    let mut colors = vec![];
    if let Some(json::Value::Obj(list)) = field("colors") {
        for (name, v) in list {
            let json::Value::Str(s) = v else { continue };
            let Some(c) = parse_hex(s) else {
                return Err(format!("“{name}” is not a color"));
            };
            if base.get(name).is_some_and(|b| b != c) {
                colors.push((name.clone(), c));
            }
        }
    }
    Ok(Imported {
        name: text("name").unwrap_or_default(),
        light,
        accent,
        colors,
    })
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Whether Windows asks apps for the light theme. `SUP_SYSTEM_THEME`
/// overrides it for tests and screenshots.
pub fn system_light() -> bool {
    if let Ok(v) = std::env::var("SUP_SYSTEM_THEME") {
        return v == "light";
    }
    win::apps_use_light()
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

    pub fn apps_use_light() -> bool {
        let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
            .encode_utf16()
            .collect();
        let name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
        let mut data: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: the strings end in NUL and the buffer holds one DWORD.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut data as *mut u32).cast(),
                &mut size,
            )
        };
        status == 0 && data == 1
    }
}

#[cfg(target_os = "macos")]
mod win {
    pub fn apps_use_light() -> bool {
        crate::mac::light_theme()
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod win {
    pub fn apps_use_light() -> bool {
        false
    }
}

/// Just enough JSON for theme files: objects, arrays, strings, numbers,
/// booleans and null.
pub mod json {
    #[derive(Clone, Debug, PartialEq)]
    pub enum Value {
        Null,
        Bool(bool),
        Num(f64),
        Str(String),
        Arr(Vec<Value>),
        Obj(Vec<(String, Value)>),
    }

    pub fn parse(text: &str) -> Result<Value, String> {
        let mut p = Parser {
            s: text.as_bytes(),
            at: 0,
        };
        let v = p.value(0)?;
        p.space();
        if p.at != p.s.len() {
            return Err("extra text after the end".into());
        }
        Ok(v)
    }

    struct Parser<'a> {
        s: &'a [u8],
        at: usize,
    }

    impl Parser<'_> {
        fn space(&mut self) {
            while self.at < self.s.len() && self.s[self.at].is_ascii_whitespace() {
                self.at += 1;
            }
        }

        fn eat(&mut self, c: u8) -> Result<(), String> {
            self.space();
            if self.s.get(self.at) == Some(&c) {
                self.at += 1;
                Ok(())
            } else {
                Err(format!("expected “{}” at byte {}", c as char, self.at))
            }
        }

        fn value(&mut self, depth: usize) -> Result<Value, String> {
            if depth > 32 {
                return Err("nested too deep".into());
            }
            self.space();
            match self.s.get(self.at) {
                Some(b'{') => {
                    self.at += 1;
                    let mut fields = vec![];
                    self.space();
                    if self.s.get(self.at) == Some(&b'}') {
                        self.at += 1;
                        return Ok(Value::Obj(fields));
                    }
                    loop {
                        self.space();
                        let key = self.string()?;
                        self.eat(b':')?;
                        fields.push((key, self.value(depth + 1)?));
                        self.space();
                        match self.s.get(self.at) {
                            Some(b',') => self.at += 1,
                            Some(b'}') => {
                                self.at += 1;
                                return Ok(Value::Obj(fields));
                            }
                            _ => return Err(format!("expected “,” or “}}” at byte {}", self.at)),
                        }
                    }
                }
                Some(b'[') => {
                    self.at += 1;
                    let mut items = vec![];
                    self.space();
                    if self.s.get(self.at) == Some(&b']') {
                        self.at += 1;
                        return Ok(Value::Arr(items));
                    }
                    loop {
                        items.push(self.value(depth + 1)?);
                        self.space();
                        match self.s.get(self.at) {
                            Some(b',') => self.at += 1,
                            Some(b']') => {
                                self.at += 1;
                                return Ok(Value::Arr(items));
                            }
                            _ => return Err(format!("expected “,” or “]” at byte {}", self.at)),
                        }
                    }
                }
                Some(b'"') => Ok(Value::Str(self.string()?)),
                Some(b't') => self.word("true", Value::Bool(true)),
                Some(b'f') => self.word("false", Value::Bool(false)),
                Some(b'n') => self.word("null", Value::Null),
                Some(c) if *c == b'-' || c.is_ascii_digit() => {
                    let start = self.at;
                    while self.at < self.s.len()
                        && matches!(
                            self.s[self.at],
                            b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                        )
                    {
                        self.at += 1;
                    }
                    std::str::from_utf8(&self.s[start..self.at])
                        .ok()
                        .and_then(|t| t.parse().ok())
                        .map(Value::Num)
                        .ok_or_else(|| format!("bad number at byte {start}"))
                }
                _ => Err(format!("unexpected text at byte {}", self.at)),
            }
        }

        fn word(&mut self, w: &str, v: Value) -> Result<Value, String> {
            if self.s[self.at..].starts_with(w.as_bytes()) {
                self.at += w.len();
                Ok(v)
            } else {
                Err(format!("unexpected text at byte {}", self.at))
            }
        }

        fn string(&mut self) -> Result<String, String> {
            if self.s.get(self.at) != Some(&b'"') {
                return Err(format!("expected a string at byte {}", self.at));
            }
            self.at += 1;
            let mut out: Vec<u8> = vec![];
            loop {
                let Some(&c) = self.s.get(self.at) else {
                    return Err("unfinished string".into());
                };
                self.at += 1;
                match c {
                    b'"' => break,
                    b'\\' => {
                        let Some(&e) = self.s.get(self.at) else {
                            return Err("unfinished string".into());
                        };
                        self.at += 1;
                        match e {
                            b'"' | b'\\' | b'/' => out.push(e),
                            b'n' => out.push(b'\n'),
                            b't' => out.push(b'\t'),
                            b'r' => out.push(b'\r'),
                            b'b' => out.push(8),
                            b'f' => out.push(12),
                            b'u' => {
                                let hex = self
                                    .s
                                    .get(self.at..self.at + 4)
                                    .and_then(|h| std::str::from_utf8(h).ok())
                                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                                    .ok_or("bad escape")?;
                                self.at += 4;
                                let ch = char::from_u32(hex).unwrap_or('\u{fffd}');
                                let mut buf = [0; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            }
                            _ => return Err("bad escape".into()),
                        }
                    }
                    c => out.push(c),
                }
            }
            String::from_utf8(out).map_err(|_| "text is not UTF-8".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_round_trips_through_saved_values() {
        let mut a = Appearance {
            mode: Mode::Light,
            accent: 2,
            density: 2,
            scale: 120,
            wall: Wall::Gradient("dusk"),
            side: 300,
            details: 360,
            compact: true,
            colors: vec![("text".into(), rgb(0x112233))],
            ..Default::default()
        };
        a.walls.insert(
            "a@g.us".into(),
            Wall::Image {
                path: "C:\\pics\\sea: blue.jpg".into(),
                dim: 30,
            },
        );
        a.walls.insert("local:Mira".into(), Wall::Solid("sand"));
        let saved: Vec<(String, String)> = a
            .changes(&Appearance::default())
            .into_iter()
            .filter_map(|(k, v)| Some((k, v?)))
            .collect();
        assert!(saved.iter().all(|(k, _)| k.starts_with(PREFIX)));
        assert_eq!(Appearance::load(&saved), a);
        // Dropping a chat's wallpaper clears its key.
        let mut b = a.clone();
        b.walls.remove("a@g.us");
        assert_eq!(
            b.changes(&a),
            vec![("appearance.wall.a@g.us".to_string(), None)]
        );
        assert!(
            Appearance::default()
                .changes(&Appearance::default())
                .is_empty()
        );
    }

    #[test]
    fn bad_values_fall_back_to_defaults() {
        let a = Appearance::load(&[
            ("appearance.mode".into(), "neon".into()),
            ("appearance.scale".into(), "250".into()),
            ("appearance.density".into(), "9".into()),
            ("appearance.wall".into(), "solid:plaid".into()),
            ("appearance.side".into(), "90".into()),
            ("appearance.colors".into(), "nope=#123456;text=red".into()),
            ("settings.privacy".into(), "on".into()),
        ]);
        assert_eq!(a.mode, Mode::Dark);
        assert_eq!(a.scale, 100);
        assert_eq!(a.density, 2);
        assert_eq!(a.wall, Wall::Doodle);
        assert_eq!(
            a.side, SIDE_MIN,
            "a narrow saved width grows to the minimum"
        );
        assert!(a.colors.is_empty());
    }

    #[test]
    fn text_size_steps_stop_at_the_ends() {
        let mut a = Appearance::default();
        a.step_scale(1);
        assert_eq!(a.scale, 110);
        for _ in 0..9 {
            a.step_scale(1);
        }
        assert_eq!(a.scale, 130);
        a.step_scale(0);
        assert_eq!(a.scale, 100);
        for _ in 0..9 {
            a.step_scale(-1);
        }
        assert_eq!(a.scale, 90);
    }

    #[test]
    fn dark_mint_matches_the_slint_defaults() {
        let p = Palette::new(false, &ACCENTS[0]);
        assert_eq!(hex(p.base), "#101417");
        assert_eq!(hex(p.mint), "#62dfb9");
        assert_eq!(hex(p.outgoing), "#174c41");
        assert_eq!(hex(p.on_accent), "#0f3028");
        assert_eq!(hex(p.row_current), "#223b37");
        assert_eq!(hex(p.selected), "#62dfb91f");
    }

    /// WCAG AA: 4.5 for text, 3 for large text and icons. Checked for every
    /// accent in both themes.
    #[test]
    fn both_themes_meet_wcag_aa() {
        for light in [false, true] {
            for accent in &ACCENTS {
                let p = Palette::new(light, accent);
                let who = format!("{} {}", if light { "light" } else { "dark" }, accent.id);
                let text = [
                    ("text on panel", p.text, p.panel),
                    ("text on base", p.text, p.base),
                    ("text on dialog", p.text, p.dialog),
                    ("text on incoming", p.text, p.incoming),
                    ("text on outgoing", p.text, p.outgoing),
                    ("soft text on panel", p.text_soft, p.panel),
                    ("muted on panel", p.muted, p.panel),
                    ("muted on surface", p.muted, p.surface),
                    ("muted on incoming", p.muted, p.incoming),
                    ("muted on well", p.muted, p.well),
                    ("time on outgoing", p.meta_out, p.outgoing),
                    ("accent on panel", p.mint, p.panel),
                    ("accent on dialog", p.mint, p.dialog),
                    ("accent on its tint", p.mint, p.mint_deep),
                    ("on-accent on accent", p.on_accent, p.mint),
                    ("count on muted badge", p.on_badge_muted, p.badge_muted),
                    ("draft on panel", p.draft, p.panel),
                    ("danger text on raised", p.danger_ink, p.raised),
                    ("warning text", p.warn_ink, p.warn),
                    ("link on incoming", p.link, p.incoming),
                    ("tooltip", p.tooltip_text, p.tooltip),
                    ("text on current row", p.text, p.row_current),
                    ("text on selected row", p.text, p.row_selected),
                    ("text on hovered menu row", p.text, p.menu_hover),
                ];
                for (what, fg, bg) in text {
                    let r = contrast(fg, bg);
                    assert!(r >= 4.5, "{who}: {what} is {r:.2}:1");
                }
                let icons = [
                    ("icon on panel", p.icon, p.panel),
                    ("read ticks on outgoing", p.read, p.outgoing),
                    ("read ticks on panel", p.read, p.panel),
                ];
                for (what, fg, bg) in icons {
                    let r = contrast(fg, bg);
                    assert!(r >= 3.0, "{who}: {what} is {r:.2}:1");
                }
            }
        }
    }

    #[test]
    fn theme_json_round_trips_and_keeps_only_changes() {
        let mut p = Palette::new(true, &ACCENTS[1]);
        p.set("text", rgb(0x0a0b0c));
        p.set("selected", rgba(0x123456, 0x20));
        let file = p.to_json("Night \"shift\"", "sky");
        let t = import(&file).unwrap();
        assert_eq!(t.name, "Night \"shift\"");
        assert!(t.light);
        assert_eq!(t.accent, 1);
        assert_eq!(
            t.colors,
            vec![
                ("text".to_string(), rgb(0x0a0b0c)),
                ("selected".to_string(), rgba(0x123456, 0x20)),
            ]
        );
        assert!(import("{\"base\": \"sepia\"}").is_err());
        assert!(import("{\"colors\": {\"text\": \"blue\"}}").is_err());
        assert!(import("not json").is_err());
        // Unknown colors are ignored.
        assert!(
            import("{\"colors\": {\"sparkle\": \"#ffffff\"}}")
                .unwrap()
                .colors
                .is_empty()
        );
    }

    #[test]
    fn json_reads_escapes_and_nesting() {
        use json::Value;
        let v = json::parse(r#"{"a": [1, -2.5e1, true, null], "b": "\u0628\n\"x\""}"#).unwrap();
        assert_eq!(
            v,
            Value::Obj(vec![
                (
                    "a".into(),
                    Value::Arr(vec![
                        Value::Num(1.0),
                        Value::Num(-25.0),
                        Value::Bool(true),
                        Value::Null
                    ])
                ),
                ("b".into(), Value::Str("ب\n\"x\"".into())),
            ])
        );
        assert!(json::parse("{\"a\": 1,}").is_err());
        assert!(json::parse(&"[".repeat(100)).is_err());
    }

    #[test]
    fn walls_decode_and_resolve_per_chat() {
        assert_eq!(
            Wall::decode("image:40:D:\\a:b.png"),
            Some(Wall::Image {
                path: "D:\\a:b.png".into(),
                dim: 40
            })
        );
        assert_eq!(Wall::decode("image:40:"), None);
        assert_eq!(
            Wall::decode("image:99:x.png"),
            Some(Wall::Image {
                path: "x.png".into(),
                dim: DIM_MAX
            })
        );
        let mut a = Appearance::default();
        a.walls.insert("x".into(), Wall::Solid("sky"));
        assert_eq!(a.wall_for("x"), &Wall::Solid("sky"));
        assert_eq!(a.wall_for("y"), &Wall::Doodle);
        let (dark, _) = Wall::Solid("sky").colors(false);
        let (light, _) = Wall::Solid("sky").colors(true);
        assert!(luminance(dark) < 0.05 && luminance(light) > 0.6);
    }
}
