//! Themes like in an IDE: complete color sets in JSON files that the user
//! picks, imports, exports and adjusts.
//!
//! A theme file has the format of the GPUI component library, which follows
//! Zed's theme files: a set with a name, an author and a list of themes, each
//! with a mode (`light` or `dark`), a font size, corner radii and its colors
//! under dotted keys such as `sidebar.background`. Kastell writes one theme
//! per file; on import it also takes a set with several themes, or a single
//! theme object without the set around it. Colors a theme leaves out come
//! from the library's defaults for its mode.
//!
//! Kastell ships its own light and dark theme and a few well-known IDE color
//! schemes. Those stay read-only; "adjust" makes a copy. The user's themes
//! live as files in the `themes` folder next to the database, so they can
//! also be edited in any text editor and loaded again.
//!
//! The user picks one theme for light mode and one for dark mode, like the
//! preferred light and dark theme of an IDE; [`crate::theme::Appearance`]
//! still decides which of the two shows.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::theme::{Theme, ThemeConfig, ThemeMode, ThemeSet, try_parse_color};
use gpui_kit::{App, Global, Hsla, SharedString};
use serde_json::{Map, Value};

use crate::settings_file::{Section, SettingsFile, write_safely};

/// The built-in themes: Kastell's own pair first, then the Stalwart pair in
/// the colors of stalw.art, then the IDE classics.
static BUILT_IN: &[(&str, &str)] = &[
    ("kastell", include_str!("../assets/kastell-theme.json")),
    ("stalwart", include_str!("../assets/themes/stalwart.json")),
    ("one-dark-pro", include_str!("../assets/themes/one-dark-pro.json")),
    ("monokai", include_str!("../assets/themes/monokai.json")),
    ("dracula", include_str!("../assets/themes/dracula.json")),
    ("nord", include_str!("../assets/themes/nord.json")),
    ("github-dark", include_str!("../assets/themes/github-dark.json")),
    ("solarized-dark", include_str!("../assets/themes/solarized-dark.json")),
    ("github-light", include_str!("../assets/themes/github-light.json")),
    ("one-light", include_str!("../assets/themes/one-light.json")),
    ("solarized-light", include_str!("../assets/themes/solarized-light.json")),
];

/// The theme Kastell starts with in light mode.
pub const DEFAULT_LIGHT: &str = "kastell-light";
/// The theme Kastell starts with in dark mode.
pub const DEFAULT_DARK: &str = "kastell-dark";

/// The colors the theme editor offers, grouped as on the settings page.
/// Every other key can still be set in the file.
pub const EDITABLE: &[(&str, &[&str])] = &[
    (
        "theme-group-base",
        &[
            "background",
            "foreground",
            "muted.foreground",
            "border",
            "primary.background",
            "primary.foreground",
            "accent.background",
            "accent.foreground",
            "selection.background",
            "link",
        ],
    ),
    (
        "theme-group-sidebar",
        &[
            "sidebar.background",
            "sidebar.foreground",
            "sidebar.accent.background",
            "sidebar.accent.foreground",
            "sidebar.border",
            "title_bar.background",
        ],
    ),
    ("theme-group-list", &["list.hover.background", "list.active.background", "list.active.border"]),
    ("theme-group-status", &["warning.background", "danger.background", "success.background", "info.background"]),
    ("theme-group-avatars", &["chart.1", "chart.2", "chart.3", "chart.4", "chart.5"]),
];

/// The color a theme gives a key, after the defaults filled what it leaves
/// out. Only the keys in [`EDITABLE`] are known.
pub fn color_of(theme: &Theme, key: &str) -> Option<Hsla> {
    Some(match key {
        "background" => theme.background,
        "foreground" => theme.foreground,
        "muted.foreground" => theme.muted_foreground,
        "border" => theme.border,
        "primary.background" => theme.primary,
        "primary.foreground" => theme.primary_foreground,
        "accent.background" => theme.accent,
        "accent.foreground" => theme.accent_foreground,
        "selection.background" => theme.selection,
        "link" => theme.link,
        "sidebar.background" => theme.sidebar,
        "sidebar.foreground" => theme.sidebar_foreground,
        "sidebar.accent.background" => theme.sidebar_accent,
        "sidebar.accent.foreground" => theme.sidebar_accent_foreground,
        "sidebar.border" => theme.sidebar_border,
        "title_bar.background" => theme.title_bar,
        "list.hover.background" => theme.list_hover,
        "list.active.background" => theme.list_active,
        "list.active.border" => theme.list_active_border,
        "warning.background" => theme.warning,
        "danger.background" => theme.danger,
        "success.background" => theme.success,
        "info.background" => theme.info,
        "chart.1" => theme.chart_1,
        "chart.2" => theme.chart_2,
        "chart.3" => theme.chart_3,
        "chart.4" => theme.chart_4,
        "chart.5" => theme.chart_5,
        _ => return None,
    })
}

/// What went wrong with a theme file.
#[derive(Debug, Clone, PartialEq)]
pub enum ThemeError {
    /// The file could not be read or written.
    Io(String),
    /// The file is not JSON, or not shaped like a theme.
    Json(String),
    /// The file holds no theme.
    Empty,
    /// A theme has no name.
    NoName,
    /// A color value is not a color.
    Color { theme: String, key: String, value: String },
    /// Built-in themes cannot be changed or removed.
    BuiltIn,
    /// No theme has this id.
    Unknown,
}

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ThemeError::Io(error) | ThemeError::Json(error) => f.write_str(error),
            ThemeError::Empty => f.write_str("the file holds no theme"),
            ThemeError::NoName => f.write_str("a theme has no name"),
            ThemeError::Color { theme, key, value } => write!(f, "{theme}: {key} = {value:?} is not a color"),
            ThemeError::BuiltIn => f.write_str("built-in themes cannot be changed"),
            ThemeError::Unknown => f.write_str("no such theme"),
        }
    }
}

impl std::error::Error for ThemeError {}

fn io(error: std::io::Error) -> ThemeError {
    ThemeError::Io(error.to_string())
}

/// The colors a theme card shows as its preview.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Preview {
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    pub sidebar: Hsla,
    pub border: Hsla,
    pub primary: Hsla,
    pub selected: Hsla,
    pub flag: Hsla,
    pub avatars: [Hsla; 5],
}

/// The colors a theme comes to once the defaults fill what it leaves out.
pub fn resolve(config: &Rc<ThemeConfig>) -> Theme {
    let mut theme = Theme::default();
    theme.mode = config.mode;
    theme.apply_config(config);
    theme
}

impl Preview {
    fn of(config: &Rc<ThemeConfig>) -> Self {
        let theme = resolve(config);
        Self {
            background: theme.background,
            foreground: theme.foreground,
            muted: theme.muted_foreground,
            sidebar: theme.sidebar,
            border: theme.border,
            primary: theme.primary,
            selected: theme.list_active,
            flag: theme.warning,
            avatars: [theme.chart_1, theme.chart_2, theme.chart_3, theme.chart_4, theme.chart_5],
        }
    }
}

/// One theme the user can pick.
#[derive(Debug, Clone)]
pub struct ThemeEntry {
    /// Stable key, also the file name of a user theme.
    pub id: SharedString,
    pub config: Rc<ThemeConfig>,
    pub author: Option<SharedString>,
    /// Shipped with Kastell, so read-only.
    pub built_in: bool,
    pub preview: Preview,
}

impl ThemeEntry {
    fn new(id: SharedString, config: ThemeConfig, author: Option<SharedString>, built_in: bool) -> Self {
        let config = Rc::new(config);
        let preview = Preview::of(&config);
        Self { id, config, author, built_in, preview }
    }

    pub fn name(&self) -> &SharedString {
        &self.config.name
    }

    pub fn mode(&self) -> ThemeMode {
        self.config.mode
    }

    /// The theme as a file: a set holding this one theme, without the
    /// empty fields, so it reads well and imports again unchanged.
    pub fn to_json(&self) -> String {
        let mut theme = serde_json::to_value(&*self.config).unwrap_or(Value::Null);
        if let Value::Object(map) = &mut theme {
            map.remove("is_default");
        }
        prune(&mut theme);
        let mut set = Map::new();
        set.insert("name".into(), Value::String(self.config.name.to_string()));
        if let Some(author) = &self.author {
            set.insert("author".into(), Value::String(author.to_string()));
        }
        set.insert("themes".into(), Value::Array(vec![theme]));
        let mut text = serde_json::to_string_pretty(&Value::Object(set)).unwrap_or_default();
        text.push('\n');
        text
    }
}

/// Drops `null` fields and objects left empty, at any depth.
fn prune(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|_, v| !v.is_null());
            for v in map.values_mut() {
                prune(v);
            }
            map.retain(|_, v| !matches!(v, Value::Object(m) if m.is_empty()));
        }
        Value::Array(items) => items.iter_mut().for_each(prune),
        _ => {}
    }
}

/// Reads a theme file: a set of themes or a single theme. Every color must
/// parse, so a typo shows on import and not as a silent default later.
pub fn parse(text: &str) -> Result<Vec<(ThemeConfig, Option<SharedString>)>, ThemeError> {
    let value: Value = serde_json::from_str(text).map_err(|e| ThemeError::Json(e.to_string()))?;
    let (themes, author) = if value.get("themes").is_some() {
        let set: ThemeSet = serde_json::from_value(value).map_err(|e| ThemeError::Json(e.to_string()))?;
        (set.themes, set.author)
    } else {
        let theme: ThemeConfig = serde_json::from_value(value).map_err(|e| ThemeError::Json(e.to_string()))?;
        (vec![theme], None)
    };
    if themes.is_empty() {
        return Err(ThemeError::Empty);
    }
    for theme in &themes {
        if theme.name.trim().is_empty() {
            return Err(ThemeError::NoName);
        }
        let colors = serde_json::to_value(&theme.colors).unwrap_or(Value::Null);
        for (key, value) in colors.as_object().into_iter().flatten() {
            if let Some(text) = value.as_str()
                && try_parse_color(text).is_err()
            {
                return Err(ThemeError::Color {
                    theme: theme.name.to_string(),
                    key: key.clone(),
                    value: text.to_owned(),
                });
            }
        }
    }
    Ok(themes.into_iter().map(|theme| (theme, author.clone())).collect())
}

/// A file-name-safe key from a theme name: "One Dark Pro" → "one-dark-pro".
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        let c = match c {
            'ä' => "ae",
            'ö' => "oe",
            'ü' => "ue",
            'ß' => "ss",
            c if c.is_ascii_alphanumeric() => {
                slug.push(c);
                continue;
            }
            _ => "-",
        };
        slug.push_str(c);
    }
    let slug = slug.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    if slug.is_empty() { "theme".into() } else { slug }
}

/// All themes, the user's pick for light and dark mode, and where the user's
/// themes and the pick are saved. Tests keep everything in memory.
#[derive(Debug, Clone)]
pub struct ThemeLibrary {
    themes: Vec<ThemeEntry>,
    light: SharedString,
    dark: SharedString,
    dir: Option<PathBuf>,
    /// Where the pick is saved.
    settings: SettingsFile,
}

/// What "Undo" in the settings puts back: which themes are picked, and one
/// theme that was edited.
#[derive(Debug, Clone)]
pub struct Picks {
    light: SharedString,
    dark: SharedString,
    /// The id of the edited theme and the theme, `None` if there is none.
    edited: Option<(SharedString, Option<ThemeEntry>)>,
}

impl PartialEq for Picks {
    fn eq(&self, other: &Self) -> bool {
        let edited = |picks: &Self| picks.edited.clone().map(|(id, theme)| (id, theme.map(|theme| theme.to_json())));
        self.light == other.light && self.dark == other.dark && edited(self) == edited(other)
    }
}

impl Picks {
    pub fn edited(&self) -> Option<&str> {
        self.edited.as_ref().map(|(id, _)| id.as_ref())
    }

    /// Says that the theme with this id was not there yet.
    pub fn without(mut self, id: SharedString) -> Self {
        self.edited = Some((id, None));
        self
    }

    fn write(&self, section: &mut Section) {
        section.set("light", self.light.as_ref());
        section.set("dark", self.dark.as_ref());
    }
}

/// The pick's section in the settings file.
const SECTION: &str = "themes";

impl Global for ThemeLibrary {}

impl Default for ThemeLibrary {
    fn default() -> Self {
        Self::built_in()
    }
}

impl ThemeLibrary {
    /// Only the built-in themes, with Kastell's own pair picked.
    pub fn built_in() -> Self {
        let mut themes = Vec::new();
        for (file, text) in BUILT_IN {
            let parsed = parse(text).unwrap_or_else(|e| panic!("built-in theme {file} is invalid: {e}"));
            for (config, author) in parsed {
                let id = if parsed_len(text) > 1 { slug(&config.name) } else { (*file).to_owned() };
                themes.push(ThemeEntry::new(id.into(), config, author, true));
            }
        }
        Self {
            themes,
            light: DEFAULT_LIGHT.into(),
            dark: DEFAULT_DARK.into(),
            dir: None,
            settings: SettingsFile::default(),
        }
    }

    /// The built-in themes, the user's themes from `dir` and the saved pick.
    /// A file that does not parse is skipped and logged.
    pub fn load(dir: PathBuf, settings: &SettingsFile) -> Self {
        let mut library = Self::built_in();
        let mut files: Vec<PathBuf> =
            std::fs::read_dir(&dir).map(|entries| entries.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        files.retain(|path| path.extension().is_some_and(|ext| ext == "json"));
        files.sort();
        for path in files {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            match std::fs::read_to_string(&path).map_err(io).and_then(|text| parse(&text)) {
                Ok(mut parsed) => {
                    let (config, author) = parsed.remove(0);
                    if library.get(stem).is_none() {
                        library.themes.push(ThemeEntry::new(stem.to_owned().into(), config, author, false));
                    }
                }
                Err(error) => tracing::warn!(path = %path.display(), %error, "skipped a theme file"),
            }
        }
        let picks = settings.section(SECTION);
        let picked = |key, dark: bool| {
            let theme = library.get(picks.text(key)?)?;
            (theme.mode().is_dark() == dark).then(|| theme.id.clone())
        };
        let (light, dark) = (picked("light", false), picked("dark", true));
        library.light = light.unwrap_or(library.light);
        library.dark = dark.unwrap_or(library.dark);
        library.dir = Some(dir);
        library.settings = settings.clone();
        library
    }

    /// The folder of the user's themes, next to the database.
    pub fn default_dir() -> PathBuf {
        kastell_core::store::default_path().with_file_name("themes")
    }

    pub fn themes(&self) -> &[ThemeEntry] {
        &self.themes
    }

    pub fn get(&self, id: &str) -> Option<&ThemeEntry> {
        self.themes.iter().find(|t| t.id == id)
    }

    /// The theme picked for a mode.
    pub fn active(&self, mode: ThemeMode) -> &ThemeEntry {
        let (id, fallback) = if mode.is_dark() { (&self.dark, DEFAULT_DARK) } else { (&self.light, DEFAULT_LIGHT) };
        self.get(id).or_else(|| self.get(fallback)).expect("the Kastell themes are built in")
    }

    /// Whether a theme is the one picked for its mode.
    pub fn is_active(&self, id: &str) -> bool {
        self.light == id || self.dark == id
    }

    /// Where a user theme is saved; built-in themes have no file.
    pub fn path(&self, id: &str) -> Option<PathBuf> {
        let theme = self.get(id)?;
        if theme.built_in {
            return None;
        }
        Some(self.dir.as_ref()?.join(format!("{id}.json")))
    }

    /// Picks a theme for its mode.
    pub fn select(&mut self, id: &str) -> Result<(), ThemeError> {
        let theme = self.get(id).ok_or(ThemeError::Unknown)?;
        if theme.mode().is_dark() {
            self.dark = theme.id.clone();
        } else {
            self.light = theme.id.clone();
        }
        self.save_choice()
    }

    fn save_choice(&self) -> Result<(), ThemeError> {
        self.settings.save(SECTION, |section| self.picks(None).write(section)).map_err(io)
    }

    /// The picks now, and the theme with the id `edited`.
    pub fn picks(&self, edited: Option<&str>) -> Picks {
        let edited = edited.map(|id| (id.to_owned().into(), self.get(id).cloned()));
        Picks { light: self.light.clone(), dark: self.dark.clone(), edited }
    }

    /// Puts back what was there before a change that led to `after`. Returns
    /// `false` and changes nothing if something else changed it since, also
    /// in the files.
    pub fn put_back(&mut self, before: &Picks, after: &Picks) -> Result<bool, ThemeError> {
        if self.picks(after.edited()) != *after {
            return Ok(false);
        }
        let picked = (&before.light, &before.dark) != (&after.light, &after.dark);
        let mut section = Section::default();
        after.write(&mut section);
        if picked && self.settings.differs(SECTION, &section) {
            return Ok(false);
        }
        if let (Some((id, old)), Some((_, Some(new)))) = (&before.edited, &after.edited)
            && old.as_ref().is_none_or(|old| old.to_json() != new.to_json())
        {
            let path = self.path(id);
            if let Some(path) = &path {
                match std::fs::read_to_string(path) {
                    Ok(text) if text == new.to_json() => {}
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(io(error)),
                    _ => return Ok(false),
                }
            }
            if let Some(old) = old {
                self.write(old)?;
            } else if let Some(path) = path {
                std::fs::remove_file(path).map_err(io)?;
            }
            self.themes.retain_mut(|theme| {
                if theme.id != *id {
                    return true;
                }
                if let Some(old) = old {
                    theme.clone_from(old);
                }
                old.is_some()
            });
        }
        if picked {
            self.light = before.light.clone();
            self.dark = before.dark.clone();
            self.save_choice()?;
        }
        Ok(true)
    }

    fn unique_id(&self, name: &str) -> SharedString {
        let base = slug(name);
        let taken = |id: &str| {
            self.get(id).is_some() || self.dir.as_ref().is_some_and(|dir| dir.join(format!("{id}.json")).exists())
        };
        if !taken(&base) {
            return base.into();
        }
        (2..).map(|n| format!("{base}-{n}")).find(|id| !taken(id)).expect("some number is free").into()
    }

    fn unique_name(&self, name: &str) -> String {
        if !self.themes.iter().any(|t| t.name() == name) {
            return name.to_owned();
        }
        (2..)
            .map(|n| format!("{name} {n}"))
            .find(|candidate| !self.themes.iter().any(|t| t.name() == candidate))
            .expect("some number is free")
    }

    fn write(&self, theme: &ThemeEntry) -> Result<(), ThemeError> {
        let Some(path) = self.path(&theme.id) else { return Ok(()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        write_safely(&path, theme.to_json().as_bytes()).map_err(io)
    }

    fn add(&mut self, mut config: ThemeConfig, author: Option<SharedString>) -> Result<SharedString, ThemeError> {
        config.name = self.unique_name(&config.name).into();
        config.is_default = false;
        let id = self.unique_id(&config.name);
        let theme = ThemeEntry::new(id.clone(), config, author, false);
        self.themes.push(theme);
        let theme = self.themes.last().expect("just added");
        if let Err(error) = self.write(theme) {
            self.themes.pop();
            return Err(error);
        }
        Ok(id)
    }

    /// Adds every theme of a theme file. A name Kastell already has gets a
    /// number, so nothing is overwritten. Returns the ids of the new themes.
    pub fn import(&mut self, text: &str) -> Result<Vec<SharedString>, ThemeError> {
        let parsed = parse(text)?;
        parsed.into_iter().map(|(config, author)| self.add(config, author)).collect()
    }

    /// Reads a theme file and adds its themes.
    pub fn import_file(&mut self, path: &Path) -> Result<Vec<SharedString>, ThemeError> {
        let text = std::fs::read_to_string(path).map_err(io)?;
        self.import(&text)
    }

    /// Writes a theme to a file of the user's choice.
    pub fn export_file(&self, id: &str, path: &Path) -> Result<(), ThemeError> {
        let theme = self.get(id).ok_or(ThemeError::Unknown)?;
        std::fs::write(path, theme.to_json()).map_err(io)
    }

    /// A copy of a theme under a new name, to adjust it; built-in themes are
    /// adjusted this way.
    pub fn duplicate(&mut self, id: &str, name: &str) -> Result<SharedString, ThemeError> {
        let theme = self.get(id).ok_or(ThemeError::Unknown)?;
        let mut config = (*theme.config).clone();
        config.name = name.to_owned().into();
        self.add(config, None)
    }

    /// Changes a user theme through its JSON form and saves it.
    fn edit(&mut self, id: &str, change: impl FnOnce(&mut Map<String, Value>)) -> Result<(), ThemeError> {
        let index = self.themes.iter().position(|t| t.id == id).ok_or(ThemeError::Unknown)?;
        if self.themes[index].built_in {
            return Err(ThemeError::BuiltIn);
        }
        let mut value =
            serde_json::to_value(&*self.themes[index].config).map_err(|e| ThemeError::Json(e.to_string()))?;
        let Value::Object(map) = &mut value else { return Err(ThemeError::Json("not an object".into())) };
        change(map);
        prune(&mut value);
        let config: ThemeConfig = serde_json::from_value(value).map_err(|e| ThemeError::Json(e.to_string()))?;
        let old = self.themes[index].clone();
        self.themes[index] = ThemeEntry::new(old.id.clone(), config, old.author.clone(), false);
        if let Err(error) = self.write(&self.themes[index]) {
            self.themes[index] = old;
            return Err(error);
        }
        // A theme that changed mode no longer fits the slot it was picked for.
        let dark = self.themes[index].mode().is_dark();
        if dark && self.light == id {
            self.light = DEFAULT_LIGHT.into();
        }
        if !dark && self.dark == id {
            self.dark = DEFAULT_DARK.into();
        }
        self.save_choice()
    }

    /// Sets one color of a user theme; an empty value removes it, so the
    /// default for the mode applies again.
    pub fn set_color(&mut self, id: &str, key: &str, value: &str) -> Result<(), ThemeError> {
        let value = value.trim();
        if !value.is_empty() && try_parse_color(value).is_err() {
            let name = self.get(id).map(|t| t.name().to_string()).unwrap_or_default();
            return Err(ThemeError::Color { theme: name, key: key.to_owned(), value: value.to_owned() });
        }
        self.edit(id, |map| {
            let colors = map.entry("colors").or_insert_with(|| Value::Object(Map::new()));
            if let Value::Object(colors) = colors {
                if value.is_empty() {
                    colors.remove(key);
                } else {
                    colors.insert(key.to_owned(), Value::String(value.to_owned()));
                }
            }
        })
    }

    /// Renames a user theme; its file keeps its name.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), ThemeError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ThemeError::NoName);
        }
        self.edit(id, |map| {
            map.insert("name".into(), Value::String(name.to_owned()));
        })
    }

    /// Makes a user theme a light or a dark one.
    pub fn set_mode(&mut self, id: &str, mode: ThemeMode) -> Result<(), ThemeError> {
        self.edit(id, |map| {
            map.insert("mode".into(), serde_json::to_value(mode).unwrap_or(Value::Null));
        })
    }

    /// Loads a user theme again from its file, after it was edited outside
    /// Kastell.
    pub fn reload(&mut self, id: &str) -> Result<(), ThemeError> {
        let path = self.path(id).ok_or(ThemeError::BuiltIn)?;
        let text = std::fs::read_to_string(&path).map_err(io)?;
        let (config, author) = parse(&text)?.remove(0);
        let index = self.themes.iter().position(|t| t.id == id).ok_or(ThemeError::Unknown)?;
        self.themes[index] = ThemeEntry::new(id.to_owned().into(), config, author, false);
        self.edit(id, |_| {})
    }

    /// Removes a user theme and its file. If it was picked, Kastell's own
    /// theme takes its place.
    pub fn remove(&mut self, id: &str) -> Result<(), ThemeError> {
        let theme = self.get(id).ok_or(ThemeError::Unknown)?;
        if theme.built_in {
            return Err(ThemeError::BuiltIn);
        }
        if let Some(path) = self.path(id) {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io(error)),
            }
        }
        self.themes.retain(|t| t.id != id);
        if self.light == id {
            self.light = DEFAULT_LIGHT.into();
        }
        if self.dark == id {
            self.dark = DEFAULT_DARK.into();
        }
        self.save_choice()
    }
}

fn parsed_len(text: &str) -> usize {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.get("themes").and_then(Value::as_array).map(Vec::len))
        .unwrap_or(1)
}

/// The theme library, with only the built-in themes until [`crate::init`]
/// loads the user's.
pub fn library(cx: &App) -> &ThemeLibrary {
    cx.global::<ThemeLibrary>()
}

/// Makes sure the library exists, for tests that skip [`crate::init`].
pub fn ensure_library(cx: &mut App) {
    if !cx.has_global::<ThemeLibrary>() {
        cx.set_global(ThemeLibrary::built_in());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_theme_parses_and_has_a_preview() {
        let library = ThemeLibrary::built_in();
        let names: Vec<_> = library.themes().iter().map(|t| t.name().to_string()).collect();
        for expected in [
            "Kastell Light",
            "Kastell Dark",
            "Stalwart Light",
            "Stalwart Dark",
            "Monokai",
            "One Dark Pro",
            "Dracula",
            "Nord",
            "GitHub Light",
        ] {
            assert!(names.contains(&expected.to_owned()), "{expected} missing from {names:?}");
        }
        assert!(library.themes().iter().all(|t| t.built_in));
        assert_eq!(library.active(ThemeMode::Light).id, DEFAULT_LIGHT);
        assert_eq!(library.active(ThemeMode::Dark).id, DEFAULT_DARK);
        assert!(!library.get("stalwart-light").unwrap().mode().is_dark());
        assert!(library.get("stalwart-dark").unwrap().mode().is_dark());
        let monokai = library.get("monokai").unwrap();
        assert!(monokai.mode().is_dark());
        assert_eq!(monokai.preview.background, try_parse_color("#272822").unwrap());
        let ids: std::collections::HashSet<_> = library.themes().iter().map(|t| t.id.clone()).collect();
        assert_eq!(ids.len(), library.themes().len(), "ids are unique");
    }

    #[test]
    fn built_in_themes_cover_every_editable_color() {
        for theme in ThemeLibrary::built_in().themes() {
            let colors = serde_json::to_value(&theme.config.colors).unwrap();
            for (_, keys) in EDITABLE {
                for key in *keys {
                    assert!(colors.get(*key).is_some_and(Value::is_string), "{} lacks {key}", theme.name());
                }
            }
        }
    }

    #[test]
    fn slugs_are_file_names() {
        assert_eq!(slug("One Dark Pro"), "one-dark-pro");
        assert_eq!(slug("  Grün & Weiß!  "), "gruen-weiss");
        assert_eq!(slug("???"), "theme");
    }

    #[test]
    fn import_takes_sets_and_single_themes() {
        let mut library = ThemeLibrary::built_in();
        let single = r##"{"name": "Mitternacht", "mode": "dark", "colors": {"background": "#000000"}}"##;
        let ids = library.import(single).unwrap();
        assert_eq!(ids, vec![SharedString::from("mitternacht")]);
        let theme = library.get("mitternacht").unwrap();
        assert!(!theme.built_in);
        assert!(theme.mode().is_dark());
        let set = r##"{"name": "Paar", "author": "Ada", "themes": [
            {"name": "Paar Hell", "mode": "light", "colors": {}},
            {"name": "Paar Dunkel", "mode": "dark", "colors": {"chart.1": "#ff0000"}}
        ]}"##;
        let ids = library.import(set).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(library.get("paar-hell").unwrap().author.as_deref(), Some("Ada"));
        // The same name again gets a number instead of replacing the first.
        let again = library.import(single).unwrap();
        assert_eq!(library.get(&again[0]).unwrap().name(), "Mitternacht 2");
    }

    #[test]
    fn import_rejects_broken_files() {
        let mut library = ThemeLibrary::built_in();
        assert!(matches!(library.import("nicht json"), Err(ThemeError::Json(_))));
        assert_eq!(library.import(r#"{"name": "Leer", "themes": []}"#), Err(ThemeError::Empty));
        assert_eq!(library.import(r#"{"name": "  ", "mode": "dark"}"#), Err(ThemeError::NoName));
        let bad = r#"{"name": "Kaputt", "colors": {"background": "grünlich"}}"#;
        assert_eq!(
            library.import(bad),
            Err(ThemeError::Color { theme: "Kaputt".into(), key: "background".into(), value: "grünlich".into() })
        );
        assert!(library.get("kaputt").is_none());
    }

    #[test]
    fn export_round_trips_without_empty_fields() {
        let library = ThemeLibrary::built_in();
        let monokai = library.get("monokai").unwrap();
        let json = monokai.to_json();
        assert!(!json.contains("null"), "{json}");
        assert!(!json.contains("is_default"));
        let mut other = ThemeLibrary::built_in();
        let id = other.import(&json).unwrap().remove(0);
        let copy = other.get(&id).unwrap();
        assert_eq!(copy.name(), "Monokai 2");
        assert_eq!(copy.preview, monokai.preview);
        assert_eq!(copy.author, monokai.author);
    }

    #[test]
    fn built_in_themes_are_adjusted_as_copies() {
        let mut library = ThemeLibrary::built_in();
        assert_eq!(library.set_color("monokai", "background", "#000000"), Err(ThemeError::BuiltIn));
        assert_eq!(library.remove("monokai"), Err(ThemeError::BuiltIn));
        let id = library.duplicate("monokai", "Mein Monokai").unwrap();
        library.set_color(&id, "background", "#101010").unwrap();
        let theme = library.get(&id).unwrap();
        assert_eq!(theme.preview.background, try_parse_color("#101010").unwrap());
        assert_eq!(theme.preview.primary, library.get("monokai").unwrap().preview.primary);
        assert!(matches!(library.set_color(&id, "background", "lila?"), Err(ThemeError::Color { .. })));
        // An empty value hands the color back to the default.
        library.set_color(&id, "background", "").unwrap();
        let colors = serde_json::to_value(&library.get(&id).unwrap().config.colors).unwrap();
        assert!(colors.get("background").unwrap().is_null());
    }

    #[test]
    fn picks_follow_mode_changes_and_removal() {
        let mut library = ThemeLibrary::built_in();
        library.select("monokai").unwrap();
        library.select("github-light").unwrap();
        assert_eq!(library.active(ThemeMode::Dark).id, "monokai");
        assert_eq!(library.active(ThemeMode::Light).id, "github-light");
        let id = library.duplicate("monokai", "Kopie").unwrap();
        library.select(&id).unwrap();
        assert!(library.is_active(&id));
        library.set_mode(&id, ThemeMode::Light).unwrap();
        assert_eq!(library.active(ThemeMode::Dark).id, DEFAULT_DARK, "a light theme leaves the dark slot");
        library.select(&id).unwrap();
        assert_eq!(library.active(ThemeMode::Light).id, id);
        library.rename(&id, "Tag").unwrap();
        assert_eq!(library.get(&id).unwrap().name(), "Tag");
        assert_eq!(library.rename(&id, " "), Err(ThemeError::NoName));
        library.remove(&id).unwrap();
        assert_eq!(library.active(ThemeMode::Light).id, DEFAULT_LIGHT);
    }

    #[test]
    fn user_themes_and_picks_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let themes = dir.path().join("themes");
        let settings = || SettingsFile::open(dir.path().join("settings.json"));
        let mut library = ThemeLibrary::load(themes.clone(), &settings());
        let id = library.duplicate("one-dark-pro", "Mein One Dark").unwrap();
        library.set_color(&id, "chart.1", "#123456").unwrap();
        library.select(&id).unwrap();
        assert!(themes.join(format!("{id}.json")).exists());
        // A broken file next to it is skipped, not fatal.
        std::fs::write(themes.join("kaputt.json"), "{").unwrap();

        let library = ThemeLibrary::load(themes.clone(), &settings());
        assert_eq!(library.active(ThemeMode::Dark).id, id);
        assert_eq!(library.get(&id).unwrap().preview.avatars[0], try_parse_color("#123456").unwrap());
        assert!(library.get("kaputt").is_none());

        // Edited outside Kastell, then loaded again.
        let path = library.path(&id).unwrap();
        let text = std::fs::read_to_string(&path).unwrap().replace("#123456", "#654321");
        std::fs::write(&path, text).unwrap();
        let mut library = library;
        library.reload(&id).unwrap();
        assert_eq!(library.get(&id).unwrap().preview.avatars[0], try_parse_color("#654321").unwrap());

        library.remove(&id).unwrap();
        assert!(!path.exists());
        let library = ThemeLibrary::load(themes, &settings());
        assert_eq!(library.active(ThemeMode::Dark).id, DEFAULT_DARK);
    }

    #[test]
    fn exported_files_land_where_asked() {
        let dir = tempfile::tempdir().unwrap();
        let library = ThemeLibrary::built_in();
        let path = dir.path().join("dracula.json");
        library.export_file("dracula", &path).unwrap();
        let parsed = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed[0].0.name, "Dracula");
        assert_eq!(library.export_file("gibt-es-nicht", &path), Err(ThemeError::Unknown));
    }
}
