//! The desktop entry in `~/.config/autostart`, for desktops that follow the
//! freedesktop.org standards.

use std::path::{Path, PathBuf};

use cargo_packager_updater::semver::Version;

use super::{FLAG, Problem, read, remove};
use crate::default_mail::linux::{escape, quote};
use crate::settings_file::write_safely;

const NAME: &str = "kastell.desktop";
/// The version of the Kastell that wrote the entry.
const VERSION: &str = "X-Kastell-Version";

/// The copy of Kastell that runs now.
pub struct Program {
    /// For an AppImage its file, not the program inside.
    pub path: PathBuf,
    pub is_appimage: bool,
}

pub struct Entry {
    pub folder: PathBuf,
    pub program: Program,
    pub version: Version,
}

impl Entry {
    fn path(&self) -> PathBuf {
        self.folder.join(NAME)
    }

    pub fn is_on(&self) -> Result<bool, Problem> {
        Ok(read(&self.path())?.is_some_and(|text| {
            let written = Written(&text);
            written.is_enabled() && written.program().is_some_and(|program| program.exists())
        }))
    }

    pub fn switch(&self, on: bool) -> Result<(), Problem> {
        if on { self.write() } else { remove(&self.path()) }
    }

    pub fn follow(&self) -> Result<(), Problem> {
        let Some(text) = read(&self.path())? else { return Ok(()) };
        let written = Written(&text);
        let Some(program) = written.program() else { return Ok(()) };
        // Also after the file of an AppImage was moved, or a newer one came
        // from the download page. An older Kastell might no longer be able
        // to open the database.
        let outdated = !program.exists() || written.version().is_some_and(|version| version < self.version);
        // Whoever changed the command had a reason.
        let untouched = written.value("Exec") == Some(&command(&program));
        if written.is_enabled() && outdated && untouched { self.write() } else { Ok(()) }
    }

    fn write(&self) -> Result<(), Problem> {
        std::fs::create_dir_all(&self.folder)?;
        Ok(write_safely(&self.path(), self.text().as_bytes())?)
    }

    /// Once the program is gone, desktops ignore the entry because of
    /// `TryExec`.
    fn text(&self) -> String {
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Kastell\n\
             Exec={}\n\
             TryExec={}\n\
             Icon={}\n\
             StartupWMClass={}\n\
             Terminal=false\n\
             X-GNOME-Autostart-enabled=true\n\
             {VERSION}={}\n",
            command(&self.program.path),
            escape(&self.program.path.to_string_lossy()),
            if self.program.is_appimage { "kastell-appimage" } else { "kastell" },
            crate::APP_ID,
            self.version,
        )
    }
}

fn command(program: &Path) -> String {
    format!("{} {FLAG}", escape(&quote(&program.to_string_lossy())))
}

/// An entry as it is on disk, perhaps changed by the desktop's settings.
struct Written<'a>(&'a str);

impl<'a> Written<'a> {
    fn value(&self, key: &str) -> Option<&'a str> {
        let main = self.0.lines().skip_while(|line| line.trim() != "[Desktop Entry]").skip(1);
        main.take_while(|line| !line.starts_with('['))
            .filter_map(|line| line.split_once('='))
            .find(|(name, _)| name.trim() == key)
            .map(|(_, value)| value.trim())
    }

    /// Desktops switch an entry off in one of these ways, or remove it.
    fn is_enabled(&self) -> bool {
        self.value("Hidden") != Some("true") && self.value("X-GNOME-Autostart-enabled") != Some("false")
    }

    fn program(&self) -> Option<PathBuf> {
        self.value("TryExec").map(|value| unescape(value).into())
    }

    fn version(&self) -> Option<Version> {
        Version::parse(self.value(VERSION)?).ok()
    }
}

/// The opposite of [`escape`].
fn unescape(value: &str) -> String {
    let mut text = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => text.push('\n'),
            Some('r') => text.push('\r'),
            Some('t') => text.push('\t'),
            Some('s') => text.push(' '),
            Some(other) => text.push(other),
            None => {}
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy of Kastell whose file is there.
    fn copy(dir: &Path, name: &str, version: &str) -> Entry {
        let path = dir.join(name);
        std::fs::write(&path, "").unwrap();
        let program = Program { path, is_appimage: name.ends_with(".AppImage") };
        Entry { folder: dir.join("config/autostart"), program, version: version.parse().unwrap() }
    }

    fn written(entry: &Entry) -> String {
        std::fs::read_to_string(entry.path()).unwrap()
    }

    #[test]
    fn is_switched_on_and_off() {
        let dir = tempfile::tempdir().unwrap();
        let entry = copy(dir.path(), "My 100% Kastell.AppImage", "0.13.0");
        assert_eq!(entry.is_on(), Ok(false));
        entry.switch(true).unwrap();
        assert_eq!(entry.is_on(), Ok(true));
        let text = written(&entry);
        let file = |name: &str| dir.path().join(name).to_string_lossy().replace('\\', r"\\");
        if cfg!(unix) {
            assert!(
                text.contains(&format!("\nExec=\"{}\" --autostart\n", file("My 100%% Kastell.AppImage"))),
                "{text}"
            );
        }
        assert!(text.contains(&format!("\nTryExec={}\n", file("My 100% Kastell.AppImage"))), "{text}");
        entry.switch(true).unwrap();
        entry.switch(false).unwrap();
        entry.switch(false).unwrap();
        assert_eq!(entry.is_on(), Ok(false));
        assert_eq!(std::fs::read_dir(&entry.folder).unwrap().count(), 0, "nothing is left behind");
    }

    #[test]
    fn follows_a_moved_or_replaced_appimage() {
        let dir = tempfile::tempdir().unwrap();
        let old = copy(dir.path(), "Kastell-0.13.0.AppImage", "0.13.0");
        old.follow().unwrap();
        assert!(!old.path().exists(), "nobody asked for it");
        old.switch(true).unwrap();
        // A newer one next to it takes over, and an older one does not.
        let new = copy(dir.path(), "Kastell-0.14.0.AppImage", "0.14.0");
        new.follow().unwrap();
        assert_eq!(written(&new), new.text());
        old.follow().unwrap();
        assert_eq!(written(&new), new.text());
        // Moved: whatever still exists is better than nothing.
        std::fs::remove_file(&new.program.path).unwrap();
        assert_eq!(old.is_on(), Ok(false));
        old.follow().unwrap();
        assert_eq!(written(&old), old.text());
        assert_eq!(old.is_on(), Ok(true));
    }

    #[test]
    fn respects_what_was_changed_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let old = copy(dir.path(), "old", "0.13.0");
        let new = copy(dir.path(), "new", "0.14.0");
        old.switch(true).unwrap();
        let text = written(&old);
        for changed in [
            text.replace("Autostart-enabled=true", "Autostart-enabled=false"),
            text.replace("Terminal=false", "Hidden=true"),
        ] {
            std::fs::write(old.path(), &changed).unwrap();
            assert_eq!(old.is_on(), Ok(false));
            new.follow().unwrap();
            assert_eq!(written(&old), changed, "stays off");
        }
        let own_command = text.replace("Exec=\"", "Exec=env LANG=de \"");
        assert_ne!(own_command, text);
        std::fs::write(old.path(), &own_command).unwrap();
        assert_eq!(old.is_on(), Ok(true));
        new.follow().unwrap();
        assert_eq!(written(&old), own_command);
        // Switching it on again in Kastell counts.
        new.switch(true).unwrap();
        assert_eq!(written(&new), new.text());
    }

    #[test]
    fn says_when_the_entry_cannot_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let entry = copy(dir.path(), "kastell", "0.13.0");
        std::fs::write(dir.path().join("config"), "a file, not a folder").unwrap();
        assert!(matches!(entry.switch(true), Err(Problem::Failed(_))));
    }

    #[test]
    fn paths_survive_being_written() {
        for path in ["/a b/c", "/a\\b\nc\td", "/100%/$x"] {
            assert_eq!(unescape(&escape(path)), path);
        }
    }
}
