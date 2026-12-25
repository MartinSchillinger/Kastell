//! Automatic updates.
//!
//! Every release publishes a small manifest (`latest.json`) next to the
//! installers. Kastell checks it after start and then every few hours. Each
//! update package carries a minisign signature made with Kastell's release
//! key; the package is only installed if the signature matches the public
//! key built into this program.
//!
//! Only installed copies update themselves: the Windows setup, the macOS app
//! bundle and the Linux AppImage. Other copies (a .deb or .rpm package, a
//! plain archive, a developer build) only point to the download page.

use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cargo_packager_updater::semver::Version;
use cargo_packager_updater::url::Url;
use cargo_packager_updater::{Config, Update, UpdaterBuilder};

/// Where releases publish the update manifest.
pub const MANIFEST_URL: &str = "https://github.com/MartinSchillinger/Kastell/releases/download/updates/latest.json";

/// The download page, for copies that cannot update themselves.
pub const RELEASES_URL: &str = "https://github.com/MartinSchillinger/Kastell/releases";

/// Public half of the release signing key (minisign, base64).
pub const PUBLIC_KEY: &str = include_str!("../update-key.pub");

/// Time between checks while Kastell runs.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 3600);

/// Wait after start before the first check, so it does not slow down start.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);

/// Where updates come from and which key must have signed them.
#[derive(Debug, Clone)]
pub struct UpdateSource {
    pub manifest: Url,
    pub public_key: String,
    pub current_version: Version,
    /// How long the server may take to say whether there is an update.
    pub check_limit: Duration,
}

impl UpdateSource {
    /// The official release channel for this build.
    pub fn official() -> Self {
        Self {
            manifest: Url::parse(MANIFEST_URL).expect("valid manifest URL"),
            public_key: PUBLIC_KEY.trim().to_owned(),
            current_version: current_version(),
            check_limit: Duration::from_secs(30),
        }
    }
}

pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("valid package version")
}

/// How this copy of Kastell can be updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    /// Kastell downloads and installs the update itself.
    SelfUpdate,
    /// The user downloads the new version from the release page.
    Manual,
}

impl InstallKind {
    pub fn detect() -> Self {
        let Ok(exe) = std::env::current_exe() else { return Self::Manual };
        Self::for_executable(&exe, std::env::var_os("APPIMAGE").is_some())
    }

    /// Decides from the program's location. Separate from [`detect`] for tests.
    pub fn for_executable(exe: &std::path::Path, in_appimage: bool) -> Self {
        let self_update = if cfg!(windows) {
            // The setup puts its uninstaller next to the program.
            exe.parent().is_some_and(|dir| dir.join("uninstall.exe").is_file())
        } else if cfg!(target_os = "macos") {
            // Opened from the disk image, or from the read-only copy macOS makes
            // of a download that was never moved: nothing to replace there.
            let exe = exe.to_string_lossy();
            exe.contains(".app/Contents/MacOS/")
                && !exe.starts_with("/Volumes/Kastell")
                && !exe.contains("/AppTranslocation/")
        } else {
            in_appimage
        };
        if self_update { Self::SelfUpdate } else { Self::Manual }
    }
}

/// What to start after an update, where it is not simply the running program.
///
/// An AppImage runs from a mounted copy of itself. After an update that copy
/// is still the old version; the new one is in the AppImage file.
pub fn restart_path() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").filter(|path| cfg!(target_os = "linux") && !path.is_empty()).map(PathBuf::from)
}

/// The error with everything that led to it. On its own, a download that
/// failed only says "request or response body error".
fn with_causes(error: impl Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        let message = error.to_string();
        // Some errors already repeat their cause.
        if !text.contains(&message) {
            text = format!("{text}: {message}");
        }
        cause = error.source();
    }
    text
}

/// A newer version that was found.
#[derive(Clone)]
pub struct Available {
    pub version: String,
    pub notes: Option<String>,
    update: Arc<Update>,
}

impl std::fmt::Debug for Available {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Available").field("version", &self.version).finish_non_exhaustive()
    }
}

/// Looks for a newer version. Blocks; run it off the UI thread.
pub fn check(source: &UpdateSource) -> Result<Option<Available>, String> {
    let config = Config { endpoints: vec![source.manifest.clone()], pubkey: source.public_key.clone(), windows: None };
    let updater = UpdaterBuilder::new(source.current_version.clone(), config)
        .timeout(source.check_limit)
        .header("User-Agent", format!("Kastell/{}", source.current_version))
        .map_err(with_causes)?
        .build()
        .map_err(with_causes)?;
    let found = match updater.check() {
        // There is a newer release, but nothing to install on this system yet:
        // the macOS packages join a release later than the others.
        Err(cargo_packager_updater::Error::TargetNotFound(_)) => None,
        found => found.map_err(with_causes)?,
    };
    Ok(found.map(|update| Available {
        version: update.version.clone(),
        notes: update.body.clone(),
        update: Arc::new(update),
    }))
}

/// Downloads the package and checks its signature. Blocks.
pub fn download(available: &Available) -> Result<Vec<u8>, String> {
    let mut update = Update::clone(&available.update);
    // The limit of the check would cover the whole package and cut it off on
    // a slow line. Without one, only 30 seconds without any data end it.
    update.timeout = None;
    update.download().map_err(with_causes)
}

/// Installs a downloaded package. On Windows the setup takes over and
/// Kastell exits; elsewhere Kastell must restart afterwards. Blocks.
pub fn install(available: &Available, package: Vec<u8>) -> Result<(), String> {
    available.update.install(package).map_err(with_causes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_source_uses_this_version_and_key() {
        let source = UpdateSource::official();
        assert_eq!(source.current_version.to_string(), env!("CARGO_PKG_VERSION"));
        assert!(source.manifest.as_str().ends_with("/releases/download/updates/latest.json"));
        // A minisign public key, base64 encoded, decodes to its two text lines.
        use base64::Engine;
        let key = base64::engine::general_purpose::STANDARD.decode(&source.public_key).unwrap();
        let key = String::from_utf8(key).unwrap();
        assert!(key.starts_with("untrusted comment: minisign public key"), "{key}");
    }

    #[test]
    fn only_installed_copies_update_themselves() {
        let dir = tempfile::tempdir().unwrap();
        let loose = dir.path().join("kastell");
        assert_eq!(InstallKind::for_executable(&loose, false), InstallKind::Manual);
        if cfg!(windows) {
            std::fs::write(dir.path().join("uninstall.exe"), b"").unwrap();
            assert_eq!(InstallKind::for_executable(&loose, false), InstallKind::SelfUpdate);
        } else if cfg!(target_os = "macos") {
            let bundled = std::path::Path::new("/Applications/Kastell.app/Contents/MacOS/kastell");
            assert_eq!(InstallKind::for_executable(bundled, false), InstallKind::SelfUpdate);
            for read_only in [
                "/Volumes/Kastell/Kastell.app/Contents/MacOS/kastell",
                "/private/var/folders/ab/cd/X/AppTranslocation/12AB/d/Kastell.app/Contents/MacOS/kastell",
            ] {
                let kind = InstallKind::for_executable(std::path::Path::new(read_only), false);
                assert_eq!(kind, InstallKind::Manual, "{read_only}");
            }
        } else {
            assert_eq!(InstallKind::for_executable(&loose, true), InstallKind::SelfUpdate);
        }
    }
}
