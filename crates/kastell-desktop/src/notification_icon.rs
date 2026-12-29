//! The icon Windows shows next to Kastell's name in notifications.
//!
//! GPUI registers Kastell for notifications with its name alone. Windows then
//! shows a placeholder, even though the shortcut of the setup has the icon.
//! It wants the path of an image, not of a program with an icon in it.

/// The registry key for a program's notifications, for the current user.
#[cfg(any(windows, test))]
fn key(identifier: &str) -> String {
    format!(r"Software\Classes\AppUserModelId\{identifier}")
}

/// Next to the database. The setup's uninstaller removes it (see
/// `preinstall-section` in Cargo.toml).
#[cfg(any(windows, test))]
const FILE: &str = "notification-icon.png";

/// Tells Windows the icon. Has to run before the first notification, because
/// Windows remembers what it found then until the user signs in again.
#[cfg(windows)]
pub fn register() {
    let file = kastell_core::store::default_path().with_file_name(FILE);
    if let Err(error) = windows::register(&key(crate::IDENTIFIER), &file) {
        // Notifications still appear, only without the icon.
        tracing::warn!(%error, "could not register the icon for notifications");
    }
}

#[cfg(windows)]
mod windows {
    use std::path::Path;

    use windows_registry::CURRENT_USER;

    const ICON: &[u8] = include_bytes!("../icons/128x128.png");

    pub fn register(key: &str, file: &Path) -> std::io::Result<()> {
        // Windows reads the path without knowing Kastell's working directory.
        let file = std::path::absolute(file)?;
        // Also replaces the icon of an older version or half a file.
        if !std::fs::read(&file).is_ok_and(|there| there == ICON) {
            std::fs::write(&file, ICON)?;
        }
        CURRENT_USER.create(key)?.set_string("IconUri", file.to_string_lossy())?;
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn windows_finds_the_icon() {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("icon.png");
            let key = super::super::key(&format!("kastell-test-{}", std::process::id()));
            // GPUI writes the name into the same key.
            CURRENT_USER.create(&key).unwrap().set_string("DisplayName", "Kastell").unwrap();
            std::fs::write(&file, &ICON[..100]).unwrap();

            let registered = register(&key, &file);
            let entry = |name| CURRENT_USER.open(&key).and_then(|key| key.get_string(name));
            let (icon, name) = (entry("IconUri"), entry("DisplayName"));
            CURRENT_USER.remove_tree(&key).unwrap();

            registered.unwrap();
            assert_eq!(std::fs::read(icon.unwrap()).unwrap(), ICON);
            assert_eq!(name.unwrap(), "Kastell");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The uninstaller removes what this module writes.
    #[test]
    fn the_windows_setup_uses_the_same_names() {
        let manifest = include_str!("../Cargo.toml");
        assert!(manifest.contains(&format!("identifier = \"{}\"", crate::IDENTIFIER)));
        assert!(manifest.contains(&format!(r#"DeleteRegKey HKCU "{}""#, key("${IDENTIFIER}"))));
        assert!(manifest.contains(&format!(r#"Delete "$LOCALAPPDATA\${{PRODUCTNAME}}\{FILE}""#)));
    }
}
