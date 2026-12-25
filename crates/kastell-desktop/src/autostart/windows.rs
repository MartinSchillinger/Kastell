//! The entry in the registry's `Run` key. The Task Manager and the Windows
//! settings switch it off through a mark in another key.

use std::path::{Path, PathBuf};

use super::FLAG;

/// The entry's name, which the setup removes when Kastell is uninstalled
/// (see `preinstall-section` in Cargo.toml).
#[cfg_attr(not(windows), allow(dead_code, reason = "the tests compare it with the setup"))]
const NAME: &str = "Kastell";

fn command(program: &Path) -> String {
    format!("\"{}\" {FLAG}", program.display())
}

/// The program of an entry written by [`command`].
fn program(command: &str) -> Option<PathBuf> {
    let (path, arguments) = command.strip_prefix('"')?.split_once('"')?;
    (arguments.trim() == FLAG).then(|| path.into())
}

/// Whether the mark of the Task Manager leaves the entry on. Without a mark
/// nobody has switched it off.
fn is_approved(mark: Option<&[u8]>) -> bool {
    mark.and_then(|mark| mark.first()).is_none_or(|state| state % 2 == 0)
}

#[cfg(windows)]
pub use registry::System;

#[cfg(windows)]
mod registry {
    use windows_registry::{CURRENT_USER, Key};

    use super::super::{Problem, StartupEntry};
    use super::{NAME, command, is_approved, program};

    pub struct System;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

    /// `None` if the key or the value does not exist.
    fn found<T>(result: windows_registry::Result<T>) -> Result<Option<T>, Problem> {
        const FILE_NOT_FOUND: u32 = 0x8007_0002;
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.code().0 as u32 == FILE_NOT_FOUND => Ok(None),
            Err(error) => Err(failed(error)),
        }
    }

    fn failed(error: impl std::fmt::Display) -> Problem {
        Problem::Failed(error.to_string())
    }

    fn value<T>(key: &str, get: impl FnOnce(&Key) -> windows_registry::Result<T>) -> Result<Option<T>, Problem> {
        match found(CURRENT_USER.open(key))? {
            Some(key) => found(get(&key)),
            None => Ok(None),
        }
    }

    fn remove(key: &str) -> Result<(), Problem> {
        if value(key, |key| key.get_type(NAME))?.is_none() {
            return Ok(());
        }
        CURRENT_USER.create(key).and_then(|key| key.remove_value(NAME)).map_err(failed)
    }

    fn write() -> Result<(), Problem> {
        let command = command(&std::env::current_exe()?);
        CURRENT_USER.create(RUN).and_then(|key| key.set_string(NAME, &command)).map_err(failed)
    }

    impl StartupEntry for System {
        fn is_on(&self) -> Result<bool, Problem> {
            let entry = value(RUN, |key| key.get_string(NAME))?;
            let mark = value(APPROVED, |key| key.get_value(NAME))?;
            let is_there = entry.as_deref().and_then(program).is_some_and(|program| program.exists());
            Ok(is_there && is_approved(mark.as_deref()))
        }

        fn switch(&self, on: bool) -> Result<(), Problem> {
            if on {
                write()?;
            } else {
                remove(RUN)?;
            }
            remove(APPROVED)
        }

        fn follow(&self) -> Result<(), Problem> {
            match value(RUN, |key| key.get_string(NAME))?.as_deref().and_then(program) {
                Some(program) if !program.exists() => write(),
                _ => Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_names_the_program() {
        let path = Path::new(r"C:\Users\Ada L\AppData\Local\Kastell\kastell.exe");
        let command = command(path);
        assert_eq!(command, r#""C:\Users\Ada L\AppData\Local\Kastell\kastell.exe" --autostart"#);
        assert_eq!(program(&command).as_deref(), Some(path));
        assert_eq!(program(r"C:\kastell.exe"), None);
        assert_eq!(program(r#""C:\kastell.exe" --other"#), None);
    }

    #[test]
    fn the_task_manager_can_switch_it_off() {
        assert!(is_approved(None));
        assert!(is_approved(Some(&[2, 0, 0, 0])));
        assert!(is_approved(Some(&[6, 0, 0, 0])));
        assert!(!is_approved(Some(&[3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8])));
    }

    /// The uninstaller removes what this module writes.
    #[test]
    fn the_windows_setup_uses_the_same_names() {
        let manifest = include_str!("../../Cargo.toml");
        assert!(manifest.contains(&format!("product-name = \"{NAME}\"")));
        assert!(manifest.contains(&format!(r#"'"$INSTDIR\${{MAINBINARYNAME}}.exe" {FLAG}'"#)));
        assert!(manifest.contains(r#"DeleteRegValue HKCU "${RUNKEY}" "${PRODUCTNAME}""#));
    }
}
