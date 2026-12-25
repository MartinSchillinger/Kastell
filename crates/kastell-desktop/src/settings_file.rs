//! What the user chose in the app, all in `settings.json` next to the
//! database: one object ("section") for each group of settings.
//!
//! The file is never written in place. Kastell writes a new one next to it
//! and then lets that take its name, so a crash leaves either the old
//! choices or the new ones, never an empty or half written file. Sections
//! and values this version does not know stay as they are.
//!
//! Before 0.11.8 every group had a small text file of its own. Those are
//! taken over at the first start and stay for a while, for the case that
//! the user goes back to an earlier version.

use std::cell::RefCell;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{App, Global};
use serde_json::{Map, Value};

use crate::i18n::t_args;
use crate::toast;

/// A group of settings that is kept in the file. It is a global while
/// Kastell runs.
pub trait Setting: Global + Clone + Default {
    /// Its name in the file.
    const SECTION: &'static str;

    /// Reads the saved choices; what is missing or unknown keeps its default.
    fn read(section: &Section) -> Self;

    fn write(&self, section: &mut Section);
}

/// The values of one group of settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Section(Map<String, Value>);

impl Section {
    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        self.0.insert(key.to_owned(), value.into());
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.as_str()
    }

    // Values taken over from the files before 0.11.8 are all text.

    pub fn flag(&self, key: &str) -> Option<bool> {
        let value = self.0.get(key)?;
        value.as_bool().or_else(|| value.as_str()?.trim().parse().ok())
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        let value = self.0.get(key)?;
        value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())
    }

    pub fn list(&self, key: &str) -> Option<Vec<&str>> {
        match self.0.get(key)? {
            Value::Array(values) => Some(values.iter().filter_map(Value::as_str).collect()),
            Value::String(text) => Some(text.split(',').map(str::trim).filter(|v| !v.is_empty()).collect()),
            _ => None,
        }
    }

    pub fn map(&self, key: &str) -> Option<&Map<String, Value>> {
        self.0.get(key)?.as_object()
    }

    pub(crate) fn extend(&mut self, values: Self) {
        self.0.extend(values.0);
    }

    /// Whether all of these values are here. A missing one is `null`.
    pub(crate) fn has(&self, values: &Self) -> bool {
        values.0.iter().all(|(key, value)| self.0.get(key).unwrap_or(&Value::Null) == value)
    }

    /// Whether the values that are in both are the same.
    pub(crate) fn agrees_with(&self, other: &Self) -> bool {
        self.0.iter().all(|(key, value)| other.0.get(key).is_none_or(|own| own == value))
    }

    /// The values that are different in `after`, as they are here and there;
    /// `None` if there are none.
    pub(crate) fn changes_to(&self, after: &Self) -> Option<(Self, Self)> {
        let (mut old, mut new) = (Self::default(), Self::default());
        for key in self.0.keys().chain(after.0.keys()) {
            let value = |section: &Self| section.0.get(key).cloned().unwrap_or_default();
            if value(self) != value(after) {
                old.0.insert(key.clone(), value(self));
                new.0.insert(key.clone(), value(after));
            }
        }
        (!old.0.is_empty()).then_some((old, new))
    }

    /// The lines `key=value` of an earlier file.
    pub(crate) fn from_lines(text: &str) -> Self {
        let mut section = Self::default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            section.set(key.trim(), value.trim());
        }
        section
    }

    /// An earlier file where every line adds to the list of its key.
    fn from_repeated_lines(text: &str) -> Self {
        let mut section = Self::default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let list = section.0.entry(key.trim()).or_insert_with(|| Value::Array(Vec::new()));
            if let Value::Array(values) = list {
                values.push(value.trim().into());
            }
        }
        section
    }

    /// An earlier file that holds nothing but one value.
    fn from_value(key: &str, text: &str) -> Self {
        let mut section = Self::default();
        section.set(key, text.trim());
        section
    }
}

/// How an earlier file becomes a section.
type TakeOver = fn(&str) -> Section;

/// The files before 0.11.8 and the sections their choices are in now.
const EARLIER_FILES: &[(&str, &str, TakeOver)] = &[
    ("appearance", "appearance", |text| Section::from_value("mode", text)),
    ("theme-choice", "themes", Section::from_lines),
    ("language", "language", |text| Section::from_value("language", text)),
    ("message-list", "message_list", Section::from_lines),
    ("pane-widths", "columns", Section::from_lines),
    ("sidebar", "sidebar", Section::from_repeated_lines),
    ("calendar", "calendar", Section::from_lines),
    ("window", "window", Section::from_lines),
    ("logging", "logging", |text| Section::from_value("level", text)),
];

/// When the earlier files were taken over, in seconds since 1970.
const TAKEN_OVER_AT: &str = "taken_over_at";

/// How long the earlier files stay after that, like the copy of the
/// database an update leaves.
const KEEP_EARLIER_FILES: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Why the saved choices are not there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The file is no settings file any more; it was moved to this path.
    Damaged(PathBuf),
    /// The file is there but cannot be read, for this reason. It is left
    /// alone, so nothing can be saved either.
    Unreadable(String),
}

#[derive(Debug, Default)]
struct Contents {
    /// `None` keeps the choices only as long as Kastell runs, for tests.
    path: Option<PathBuf>,
    all: Map<String, Value>,
    /// The choices came from earlier files and are not in this one yet.
    taken_over: bool,
    error: Option<ReadError>,
}

/// The settings file. Clones are the same file.
#[derive(Debug, Clone, Default)]
pub struct SettingsFile(Rc<RefCell<Contents>>);

impl Global for SettingsFile {}

impl SettingsFile {
    pub fn default_path() -> PathBuf {
        kastell_core::store::default_path().with_file_name("settings.json")
    }

    /// Reads the file, or the earlier ones if there is none yet. Changes
    /// nothing on disk, since another Kastell may be running; that is up to
    /// [`Self::settle`].
    pub fn open(path: PathBuf) -> Self {
        let mut contents = Contents::default();
        match read(&path) {
            Ok(Some(all)) => contents.all = all,
            Ok(None) => {
                contents.all = earlier_choices(&path);
                contents.taken_over = !contents.all.is_empty();
            }
            Err(error) => contents.error = Some(error),
        }
        contents.path = Some(path);
        Self(Rc::new(RefCell::new(contents)))
    }

    /// Brings the folder in order once this Kastell is the only one: writes
    /// down what earlier files said, removes them when their time is over,
    /// and moves a damaged file out of the way. Returns what the user has
    /// to know.
    pub fn settle(&self) -> Option<Problem> {
        let mut contents = self.0.borrow_mut();
        let path = contents.path.clone()?;
        match contents.error.take() {
            Some(ReadError::Damaged(details)) => {
                tracing::warn!(%details, "the settings file is damaged");
                return Some(match move_aside(&path) {
                    Ok(kept) => Problem::Damaged(kept),
                    Err(error) => Problem::Unreadable(error.to_string()),
                });
            }
            Some(ReadError::Io(error)) => {
                tracing::warn!(%error, "could not read the settings");
                return Some(Problem::Unreadable(error.to_string()));
            }
            None => {}
        }
        if contents.taken_over {
            contents.all.insert(TAKEN_OVER_AT.into(), seconds_since_1970().into());
            // If this fails, the earlier files are still there next time.
            match write_all(&path, &contents.all) {
                Ok(()) => tracing::info!("took over the settings of an earlier version"),
                Err(error) => tracing::warn!(%error, "could not take over the settings of an earlier version"),
            }
        } else if let Some(at) = contents.all.get(TAKEN_OVER_AT).and_then(Value::as_u64)
            && seconds_since_1970().saturating_sub(at) > KEEP_EARLIER_FILES.as_secs()
        {
            remove_earlier_files(&path);
        }
        None
    }

    pub fn load<T: Setting>(&self) -> T {
        T::read(&self.section(T::SECTION))
    }

    pub(crate) fn section(&self, name: &str) -> Section {
        match self.0.borrow().all.get(name) {
            Some(Value::Object(values)) => Section(values.clone()),
            _ => Section::default(),
        }
    }

    /// Whether the file on disk has other values than these by now. One that
    /// is not there has none, and one that cannot be read is no reason
    /// either: saving says what is wrong with it.
    pub(crate) fn differs(&self, name: &str, values: &Section) -> bool {
        let Some(path) = self.0.borrow().path.clone() else { return false };
        let Ok(Some(mut on_disk)) = read(&path) else { return false };
        let section = match on_disk.remove(name) {
            Some(Value::Object(section)) => Section(section),
            _ => Section::default(),
        };
        !section.has(values)
    }

    /// Saves the values `write` sets in a section. The rest of the file
    /// stays as it is on disk, also what another Kastell wrote meanwhile. A
    /// file that cannot be read is not replaced.
    pub(crate) fn save(&self, name: &str, write: impl FnOnce(&mut Section)) -> io::Result<()> {
        let mut contents = self.0.borrow_mut();
        let mut values = Section::default();
        write(&mut values);
        merge(&mut contents.all, name, values.clone());
        let Some(path) = contents.path.clone() else { return Ok(()) };
        if let Some(mut on_disk) = read(&path)? {
            merge(&mut on_disk, name, values);
            contents.all = on_disk;
        }
        write_all(&path, &contents.all)
    }

    /// Removes the files of earlier versions before their time, when
    /// something they name is to be forgotten.
    pub fn forget_earlier_files(&self) {
        if let Some(path) = &self.0.borrow().path {
            remove_earlier_files(path);
        }
    }
}

fn merge(all: &mut Map<String, Value>, name: &str, values: Section) {
    match all.get_mut(name) {
        Some(Value::Object(section)) => section.extend(values.0),
        _ => {
            all.insert(name.to_owned(), Value::Object(values.0));
        }
    }
}

#[derive(Debug)]
enum ReadError {
    Damaged(String),
    Io(io::Error),
}

impl From<ReadError> for io::Error {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::Damaged(details) => io::Error::new(io::ErrorKind::InvalidData, details),
            ReadError::Io(error) => error,
        }
    }
}

/// Everything in the file; `None` if there is no file.
fn read(path: &Path) -> Result<Option<Map<String, Value>>, ReadError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ReadError::Io(error)),
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|error| ReadError::Damaged(error.to_string()))
}

fn write_all(path: &Path, all: &Map<String, Value>) -> io::Result<()> {
    let mut text = serde_json::to_string_pretty(all)?;
    text.push('\n');
    write_safely(path, text.as_bytes())
}

/// Replaces a file as a whole: whatever happens meanwhile, the path has
/// either the old content or all of the new one.
pub fn write_safely(path: &Path, content: &[u8]) -> io::Result<()> {
    // Where the user put a link, the file it points to is replaced.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let mut part = path.clone().into_os_string();
    part.push(format!(".{}.part", std::process::id()));
    let part = PathBuf::from(part);
    let written = std::fs::File::create(&part)
        .and_then(|mut file| file.write_all(content).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&part, &path));
    if written.is_err() {
        std::fs::remove_file(&part).ok(); // the error that matters is the first one
    }
    written
}

/// Gives a damaged file another name, one that is not taken, and returns it.
fn move_aside(path: &Path) -> io::Result<PathBuf> {
    let free = (1..)
        .map(|n| {
            path.with_file_name(if n == 1 {
                "settings.damaged.json".into()
            } else {
                format!("settings.damaged-{n}.json")
            })
        })
        .find(|candidate| !candidate.exists())
        .expect("some number is free");
    std::fs::rename(path, &free)?;
    Ok(free)
}

/// What the files before 0.11.8 next to `path` say.
fn earlier_choices(path: &Path) -> Map<String, Value> {
    let mut all = Map::new();
    for (file, section, take_over) in EARLIER_FILES {
        match std::fs::read_to_string(path.with_file_name(file)) {
            Ok(text) => {
                all.insert((*section).to_owned(), Value::Object(take_over(&text).0));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(%error, file, "could not take over the settings of an earlier version"),
        }
    }
    all
}

fn remove_earlier_files(path: &Path) {
    for (file, ..) in EARLIER_FILES {
        match std::fs::remove_file(path.with_file_name(file)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                tracing::warn!(%error, file, "could not remove the settings of an earlier version");
            }
            _ => {}
        }
    }
}

fn seconds_since_1970() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// The current choices of a group.
pub fn get<T: Setting>(cx: &App) -> T {
    cx.try_global::<T>().cloned().unwrap_or_default()
}

/// Changes choices and remembers them. Returns whether they are saved, see
/// [`save`].
pub fn update<T: Setting>(cx: &mut App, change: impl FnOnce(&mut T)) -> bool {
    let mut setting = get::<T>(cx);
    change(&mut setting);
    cx.set_global(setting);
    save::<T>(cx)
}

/// Saves the current choices of a group. If that fails, they still hold
/// until Kastell quits, the user hears about it, and this returns `false`.
pub fn save<T: Setting>(cx: &mut App) -> bool {
    let (Some(file), Some(setting)) = (cx.try_global::<SettingsFile>().cloned(), cx.try_global::<T>().cloned()) else {
        return true; // nothing is kept, as in tests
    };
    let saved = file.save(T::SECTION, |section| setting.write(section));
    if let Err(error) = &saved {
        toast::error(t_args(cx, "settings-not-saved", &[("details", &error.to_string())]), cx);
    }
    saved.is_ok()
}

/// Says that the saved choices are not there. Needs a window to show it in.
pub fn report(problem: &Problem, cx: &mut App) {
    let text = match problem {
        Problem::Damaged(kept) => {
            t_args(cx, "settings-damaged", &[("file", &kept.file_name().unwrap_or_default().to_string_lossy())])
        }
        Problem::Unreadable(details) => t_args(cx, "settings-unreadable", &[("details", details)]),
    };
    toast::error(text, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar_period::CalendarMode;
    use crate::calendar_settings::CalendarSettings;
    use crate::closing::{CloseBehavior, WindowSettings};
    use crate::language_settings::LanguageSettings;
    use crate::layout::PaneWidths;
    use crate::list_settings::{Density, ListSettings, QuickAction};
    use crate::logging::LogSettings;
    use crate::sidebar_settings::SidebarSettings;
    use crate::theme::{Appearance, AppearanceSetting};
    use gpui_kit::px;

    fn save<T: Setting>(file: &SettingsFile, setting: &T) -> io::Result<()> {
        file.save(T::SECTION, |section| setting.write(section))
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    const ACCOUNT: &str = "0193d2a4-5b6c-7d8e-9f00-112233445566";

    fn write_earlier_files(dir: &Path) {
        for (name, text) in [
            ("appearance", "dark"),
            ("theme-choice", "light=github-light\ndark=monokai\n"),
            ("language", "en"),
            (
                "message-list",
                "density=compact\nfilter=unread\ngrouped=false\nquick_actions=reply,delete\nquick_actions_offered=reply,pin,delete\n",
            ),
            ("pane-widths", "sidebar=300\nlist=420\n"),
            ("sidebar", &format!("favorite={ACCOUNT}/INBOX/A, B\nfavorite={ACCOUNT}/x=y\ncollapsed={ACCOUNT}\n")),
            ("calendar", "mode=month\ntinted_editor=true\n"),
            ("window", "close=tray\nnotification_actions=junk\n"),
            ("logging", "verbose"),
        ] {
            std::fs::write(dir.join(name), text).unwrap();
        }
    }

    #[track_caller]
    fn check_taken_over(file: &SettingsFile) {
        assert_eq!(file.load::<AppearanceSetting>().appearance, Appearance::Dark);
        assert_eq!(file.section("themes").text("dark"), Some("monokai"));
        assert_eq!(file.load::<LanguageSettings>().choice.as_str(), "en");
        let list = file.load::<ListSettings>();
        assert_eq!((list.density, list.options.grouped), (Density::Compact, false));
        assert_eq!(list.options.filter.as_str(), "unread");
        assert_eq!(
            list.quick_actions.iter().collect::<Vec<_>>(),
            [QuickAction::Reply, QuickAction::Flag, QuickAction::Delete],
            "the flag was not offered yet"
        );
        assert_eq!(file.load::<PaneWidths>(), PaneWidths { sidebar: px(300.), list: px(420.) });
        let sidebar = file.load::<SidebarSettings>();
        let folders: Vec<_> = sidebar.favorites.iter().map(|f| f.mailbox.as_str()).collect();
        assert_eq!(folders, ["INBOX/A, B", "x=y"]);
        assert_eq!(sidebar.collapsed.len(), 1);
        let calendar = file.load::<CalendarSettings>();
        assert_eq!((calendar.mode, calendar.tinted_editor), (CalendarMode::Month, true));
        let window = file.load::<WindowSettings>();
        assert_eq!(window.close, CloseBehavior::Tray);
        assert_eq!(window.notification_actions.iter().collect::<Vec<_>>(), [QuickAction::Junk]);
        assert!(file.load::<LogSettings>().verbose);
    }

    #[test]
    fn the_files_of_earlier_versions_are_taken_over_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write_earlier_files(dir.path());
        let file = SettingsFile::open(path.clone());
        check_taken_over(&file);
        assert!(!path.exists(), "opening changes nothing");
        assert_eq!(file.settle(), None);
        check_taken_over(&SettingsFile::open(path.clone()));

        // From now on they no longer count, but an earlier version finds them.
        std::fs::write(dir.path().join("appearance"), "light").unwrap();
        let file = SettingsFile::open(path.clone());
        assert_eq!(file.settle(), None);
        check_taken_over(&file);
        assert_eq!(names(dir.path()).len(), EARLIER_FILES.len() + 1);

        // After their time they go.
        let mut all = read(&path).unwrap().unwrap();
        all.insert(TAKEN_OVER_AT.into(), (seconds_since_1970() - KEEP_EARLIER_FILES.as_secs() - 60).into());
        write_all(&path, &all).unwrap();
        let file = SettingsFile::open(path);
        assert_eq!(file.settle(), None);
        check_taken_over(&file);
        assert_eq!(names(dir.path()), ["settings.json"]);
    }

    #[test]
    fn all_choices_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write_earlier_files(dir.path());
        let old = SettingsFile::open(path.clone());
        // Written the way this version writes them, not as they were taken over.
        let other = dir.path().join("new").join("settings.json");
        std::fs::create_dir(other.parent().unwrap()).unwrap();
        let new = SettingsFile::open(other.clone());
        save(&new, &old.load::<AppearanceSetting>()).unwrap();
        save(&new, &old.load::<LanguageSettings>()).unwrap();
        save(&new, &old.load::<ListSettings>()).unwrap();
        save(&new, &old.load::<PaneWidths>()).unwrap();
        save(&new, &old.load::<SidebarSettings>()).unwrap();
        save(&new, &old.load::<CalendarSettings>()).unwrap();
        save(&new, &old.load::<WindowSettings>()).unwrap();
        save(&new, &old.load::<LogSettings>()).unwrap();
        new.save("themes", |s| s.set("dark", "monokai")).unwrap();
        check_taken_over(&SettingsFile::open(other.clone()));
        assert_eq!(names(other.parent().unwrap()), ["settings.json"], "nothing is left behind");
    }

    #[test]
    fn what_this_version_does_not_know_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let file = SettingsFile::open(path.clone());
        std::fs::write(&path, r#"{"calendar": {"mode": "day", "zoom": 3}, "later": {"a": [1]}, "version": 9}"#)
            .unwrap();
        save(&file, &CalendarSettings { mode: CalendarMode::Year, tinted_editor: false }).unwrap();
        let all = Value::Object(read(&path).unwrap().unwrap());
        assert_eq!(
            all,
            serde_json::json!({
                "calendar": {"mode": "year", "tinted_editor": false, "zoom": 3}, "later": {"a": [1]}, "version": 9
            })
        );
    }

    #[test]
    fn a_damaged_file_is_kept_and_the_user_hears_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for (content, name) in [("", "settings.damaged.json"), ("{\"calendar\": {", "settings.damaged-2.json")] {
            std::fs::write(&path, content).unwrap();
            let file = SettingsFile::open(path.clone());
            assert_eq!(file.load::<CalendarSettings>().mode, CalendarMode::Week);
            assert!(save(&file, &CalendarSettings::default()).is_err(), "not replaced before it is moved");
            let kept = dir.path().join(name);
            assert_eq!(file.settle(), Some(Problem::Damaged(kept.clone())));
            assert_eq!(std::fs::read_to_string(kept).unwrap(), content);
            save(&file, &CalendarSettings { mode: CalendarMode::Day, tinted_editor: false }).unwrap();
            assert_eq!(SettingsFile::open(path.clone()).load::<CalendarSettings>().mode, CalendarMode::Day);
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        // A folder is in the way of the file.
        let file = SettingsFile::open(dir.path().to_path_buf());
        assert!(matches!(file.settle(), Some(Problem::Unreadable(_))));
        assert!(save(&file, &CalendarSettings::default()).is_err());
        assert!(dir.path().is_dir());
    }

    #[test]
    fn a_failed_write_keeps_the_old_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write_safely(&path, b"old").unwrap();
        // The new file cannot be written: a folder has its name.
        let part = dir.path().join(format!("settings.json.{}.part", std::process::id()));
        std::fs::create_dir(&part).unwrap();
        assert!(write_safely(&path, b"new").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        std::fs::remove_dir(&part).unwrap();
        write_safely(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(names(dir.path()), ["settings.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (link, target) = (dir.path().join("settings.json"), dir.path().join("dotfiles.json"));
        std::fs::write(&target, "{}").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        save(&SettingsFile::open(link.clone()), &CalendarSettings::default()).unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert!(std::fs::read_to_string(target).unwrap().contains("calendar"));
    }
}
