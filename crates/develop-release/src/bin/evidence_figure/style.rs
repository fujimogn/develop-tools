use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use toml::de::{DeTable, DeValue};

use super::{INVALID, field, io_error};

/// The repo-wide style, relative to the repository root.
pub(super) const REPO_STYLE: &str = ".config/evidence-figure.toml";

#[derive(Clone, Copy)]
pub(super) enum Role {
    Paper,
    Ink,
    Muted,
    Border,
    Panel,
    Surface,
    Track,
    Rule,
    Neutral,
    Accent,
    Better,
    Worse,
    Unchanged,
    Working,
    WorkingBorder,
    Persistent,
    PersistentBorder,
}

type Rgb = [u8; 3];

// The defaults reproduce the comparison and match figures of earlier releases. Change
// only these tables to move every kind to a different default look.
const COLORS: [(Role, &str, Rgb); 17] = [
    (Role::Paper, "paper", [0xf8, 0xfa, 0xfc]),
    (Role::Ink, "ink", [0x18, 0x28, 0x3a]),
    (Role::Muted, "muted", [0x47, 0x55, 0x69]),
    (Role::Border, "border", [0x94, 0xa3, 0xb8]),
    (Role::Panel, "panel", [0xf1, 0xf5, 0xf9]),
    (Role::Surface, "surface", [0xff, 0xff, 0xff]),
    (Role::Track, "track", [0xe2, 0xe8, 0xf0]),
    (Role::Rule, "rule", [0xcb, 0xd5, 0xe1]),
    (Role::Neutral, "neutral", [0x64, 0x74, 0x8b]),
    (Role::Accent, "accent", [0x03, 0x69, 0xa1]),
    (Role::Better, "better", [0x07, 0x59, 0x85]),
    (Role::Worse, "worse", [0x9a, 0x34, 0x12]),
    (Role::Unchanged, "unchanged", [0x33, 0x41, 0x55]),
    (Role::Working, "working", [0xe4, 0xf4, 0xeb]),
    (Role::WorkingBorder, "working_border", [0x6b, 0x9d, 0x83]),
    (Role::Persistent, "persistent", [0xe8, 0xee, 0xf6]),
    (
        Role::PersistentBorder,
        "persistent_border",
        [0x82, 0x98, 0xaf],
    ),
];

// Only these roles have their own dark color. Without a dark accent, the
// dark accent is the light accent mixed 40% toward white; the other roles a dark
// output draws are derived from the light or dark colors in `Style::color`.
const DARK_COLORS: [(Role, Rgb); 5] = [
    (Role::Paper, [0x0f, 0x17, 0x2a]),
    (Role::Ink, [0xf1, 0xf5, 0xf9]),
    (Role::Muted, [0xcb, 0xd5, 0xe1]),
    (Role::Border, [0x47, 0x55, 0x69]),
    (Role::Panel, [0x1e, 0x29, 0x3b]),
];

const DEFAULT_FONT: &str = "'Hiragino Sans', 'Yu Gothic UI', 'Meiryo', 'Noto Sans CJK JP', 'Noto Sans JP', system-ui, sans-serif";

#[derive(Clone, Copy)]
enum Measure {
    FrameRadius,
    PanelRadius,
    BoxRadius,
    LineWidth,
}

const MEASURES: [(Measure, &str, u8, u8); 4] = [
    (Measure::FrameRadius, "frame_radius", 19, 40),
    (Measure::PanelRadius, "panel_radius", 14, 30),
    (Measure::BoxRadius, "box_radius", 8, 18),
    (Measure::LineWidth, "line_width", 2, 6),
];

pub(super) struct Style {
    light: [Rgb; COLORS.len()],
    dark: [Rgb; COLORS.len()],
    dark_accent: Option<Rgb>,
    font: String,
    measures: [u8; MEASURES.len()],
}

/// A `[theme]` table from one layer, validated before it changes the style.
struct Layer {
    light: Vec<(Role, Rgb)>,
    dark: Vec<(Role, Rgb)>,
    font: Option<String>,
    measures: Vec<(Measure, u8)>,
    pair: bool,
}

impl Style {
    fn new() -> Self {
        let light = COLORS.map(|(_, _, rgb)| rgb);
        let mut dark = light;
        for (role, rgb) in DARK_COLORS {
            dark[role as usize] = rgb;
        }
        Self {
            light,
            dark,
            dark_accent: None,
            font: DEFAULT_FONT.to_owned(),
            measures: MEASURES.map(|(_, _, value, _)| value),
        }
    }

    /// Resolves the default, the repo style found from `source`, and the
    /// figure's own `[theme]`, in that order. Returns whether the figure
    /// requested a light-dark pair.
    pub(super) fn resolve(source: &Path, figure: &DeTable<'_>) -> Result<(Self, bool), String> {
        let mut style = Self::new();
        if let Some((path, text)) = repo_style(source)? {
            let located = |error: String| format!("{error} ({})", path.display());
            let parsed =
                DeTable::parse(&text).map_err(|error| located(format!("{INVALID}: {error}")))?;
            let table = parsed.get_ref();
            if let Some(key) = table.keys().find(|key| key.get_ref() != "theme") {
                return Err(located(format!(
                    "{INVALID}: unexpected style field {}",
                    key.get_ref()
                )));
            }
            if let Some(theme) = field(table, "theme") {
                let layer = Layer::parse(theme, false).map_err(located)?;
                style.apply(layer);
            }
        }
        let mut pair = false;
        if let Some(theme) = field(figure, "theme") {
            let layer = Layer::parse(theme, true)?;
            pair = layer.pair;
            style.apply(layer);
        }
        Ok((style, pair))
    }

    fn apply(&mut self, layer: Layer) {
        for (role, rgb) in layer.light {
            self.light[role as usize] = rgb;
            if matches!(role, Role::Accent) {
                // A dark accent from a lower layer belongs to its own accent.
                self.dark_accent = None;
            }
        }
        for (role, rgb) in layer.dark {
            if matches!(role, Role::Accent) {
                self.dark_accent = Some(rgb);
            } else {
                self.dark[role as usize] = rgb;
            }
        }
        if let Some(font) = layer.font {
            self.font = font;
        }
        for (measure, value) in layer.measures {
            self.measures[measure as usize] = value;
        }
    }

    pub(super) fn color(&self, role: Role, dark: bool) -> String {
        let [red, green, blue] = match (dark, role) {
            (false, _) => self.light[role as usize],
            (true, Role::Accent) => self
                .dark_accent
                .unwrap_or_else(|| lighten(self.light[role as usize])),
            // Colors that carry meaning keep their hue and are lightened like
            // the accent; the track and the rule follow the dark panel and border.
            (true, Role::Better | Role::Worse | Role::Unchanged | Role::Neutral) => {
                lighten(self.light[role as usize])
            }
            (true, Role::Track) => self.dark[Role::Panel as usize],
            (true, Role::Rule) => self.dark[Role::Border as usize],
            (true, _) => self.dark[role as usize],
        };
        format!("#{red:02x}{green:02x}{blue:02x}")
    }

    pub(super) fn font(&self) -> &str {
        &self.font
    }

    pub(super) fn frame_radius(&self) -> u8 {
        self.measures[Measure::FrameRadius as usize]
    }

    pub(super) fn panel_radius(&self) -> u8 {
        self.measures[Measure::PanelRadius as usize]
    }

    pub(super) fn box_radius(&self) -> u8 {
        self.measures[Measure::BoxRadius as usize]
    }

    pub(super) fn line_width(&self) -> u8 {
        self.measures[Measure::LineWidth as usize]
    }
}

/// Mixes a color 40% toward white.
fn lighten(rgb: Rgb) -> Rgb {
    rgb.map(|channel| {
        let channel = u16::from(channel);
        (channel + (255 - channel) * 2 / 5) as u8
    })
}

impl Layer {
    fn parse(value: &DeValue<'_>, figure: bool) -> Result<Self, String> {
        let table = value
            .as_table()
            .ok_or_else(|| format!("{INVALID}: theme must be a table"))?;
        let mut layer = Self {
            light: Vec::new(),
            dark: Vec::new(),
            font: None,
            measures: Vec::new(),
            pair: false,
        };
        for (key, value) in table {
            let (key, value) = (key.get_ref().as_ref(), value.get_ref());
            if let Some((role, _, _)) = COLORS.iter().find(|(_, name, _)| *name == key) {
                layer
                    .light
                    .push((*role, color(value, &format!("theme.{key}"))?));
            } else if let Some((measure, _, _, max)) =
                MEASURES.iter().find(|(_, name, _, _)| *name == key)
            {
                layer
                    .measures
                    .push((*measure, measure_value(value, key, *max)?));
            } else if key == "font" {
                layer.font = Some(font(value)?);
            } else if key == "dark" {
                layer.dark = dark(value)?;
            } else if key == "mode" && figure {
                if value.as_str() != Some("light-dark") {
                    return Err(format!("{INVALID}: theme.mode must be light-dark"));
                }
                layer.pair = true;
            } else {
                let roles = COLORS
                    .iter()
                    .map(|(_, name, _)| *name)
                    .chain(["font"])
                    .chain(MEASURES.iter().map(|(_, name, _, _)| *name))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "{INVALID}: unexpected theme field {key} (roles: {roles}; dark; mode for hub and nested)"
                ));
            }
        }
        Ok(layer)
    }
}

fn dark(value: &DeValue<'_>) -> Result<Vec<(Role, Rgb)>, String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{INVALID}: theme.dark must be a table"))?;
    table
        .iter()
        .map(|(key, value)| {
            let key = key.get_ref().as_ref();
            let role = DARK_COLORS
                .iter()
                .map(|(role, _)| *role)
                .chain([Role::Accent])
                .find(|role| COLORS[*role as usize].1 == key)
                .ok_or_else(|| {
                    format!("{INVALID}: unexpected theme.dark field {key} (dark outputs draw paper, ink, muted, border, panel and accent)")
                })?;
            Ok((role, color(value.get_ref(), &format!("theme.dark.{key}"))?))
        })
        .collect()
}

fn color(value: &DeValue<'_>, label: &str) -> Result<Rgb, String> {
    let digits = value
        .as_str()
        .and_then(|value| value.strip_prefix('#'))
        .filter(|value| value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| format!("{INVALID}: {label} must be #RRGGBB"))?;
    let [_, red, green, blue] = u32::from_str_radix(digits, 16)
        .expect("validated 6-digit hex")
        .to_be_bytes();
    Ok([red, green, blue])
}

fn measure_value(value: &DeValue<'_>, key: &str, max: u8) -> Result<u8, String> {
    let minimum = u8::from(key == "line_width");
    value
        .as_integer()
        .filter(|value| value.radix() == 10)
        .and_then(|value| value.as_str().parse::<u8>().ok())
        .filter(|value| (minimum..=max).contains(value))
        .ok_or_else(|| format!("{INVALID}: theme.{key} must be an integer from {minimum} to {max}"))
}

// The family is written into an XML attribute as is, so quoting and markup
// characters are rejected rather than escaped.
fn font(value: &DeValue<'_>) -> Result<String, String> {
    value
        .as_str()
        .filter(|font| {
            !font.trim().is_empty()
                && font.chars().count() <= 200
                && !font
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '"' | '<' | '>' | '&' | ';' | '{' | '}' | '\\'))
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            format!("{INVALID}: theme.font must be a CSS font-family list without \" < > & ; {{ }} or \\")
        })
}

/// Reads `.config/evidence-figure.toml` at the root of the repository that
/// contains `source`. Outside a repository there is no repo style.
fn repo_style(source: &Path) -> Result<Option<(PathBuf, String)>, String> {
    let directory = source
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let directory = fs::canonicalize(directory).map_err(|error| io_error(directory, &error))?;
    for ancestor in directory.ancestors() {
        let marker = ancestor.join(".git");
        if !marker
            .try_exists()
            .map_err(|error| io_error(&marker, &error))?
        {
            continue;
        }
        let path = ancestor.join(REPO_STYLE);
        return match fs::read_to_string(&path) {
            Ok(text) => Ok(Some((path, text))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error(&path, &error)),
        };
    }
    Ok(None)
}
