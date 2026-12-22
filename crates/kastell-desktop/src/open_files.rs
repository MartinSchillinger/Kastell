//! Files Kastell writes only so that another app can open them:
//! attachments (also decrypted ones), messages shown in the web browser and
//! files of the file storage.
//!
//! Every run of Kastell keeps them in a folder of its own in the temporary
//! directory that nobody else can look into. They go away when Kastell
//! quits, or at the next start if that did not work. They are read-only, so
//! that an app asks where to save changes instead of losing them here.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Result, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::{App, Global};

use crate::incoming;

const PREFIX: &str = "kastell-open-";

/// A file in the folder that stays locked for as long as Kastell runs.
const LOCK: &str = "kastell.lock";

/// Where versions before 0.11.4 kept these files, readable for everyone.
const OLD_FOLDERS: [&str; 3] = ["kastell-attachments", "kastell-browser", "kastell-files"];

/// The folder of this run, once a file was opened.
#[derive(Default)]
struct OpenFiles(Option<Folder>);

impl Global for OpenFiles {}

struct Folder {
    path: PathBuf,
    /// Says to other runs of Kastell that the folder is in use.
    _lock: File,
}

impl Folder {
    fn create(parent: &Path) -> Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(PREFIX);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let folder = builder.tempdir_in(parent)?;
        let lock = File::create_new(folder.path().join(LOCK))?;
        lock.lock()?;
        Ok(Self { path: folder.keep(), _lock: lock })
    }

    /// A path for a file called `name`, in a folder of its own: the app that
    /// opens it may look at what lies next to it.
    fn place(&self, name: &str) -> Result<PathBuf> {
        let folder = self.path.join(uuid::Uuid::new_v4().simple().to_string());
        std::fs::create_dir(&folder)?;
        Ok(folder.join(name))
    }
}

/// A new path for a file to be opened. `name` is a safe file name.
pub fn place(name: &str, cx: &mut App) -> Result<PathBuf> {
    let files = cx.default_global::<OpenFiles>();
    // The system may have tidied up its temporary directory meanwhile.
    let folder = match files.0.take().filter(|folder| folder.path.is_dir()) {
        Some(folder) => folder,
        None => Folder::create(&std::env::temp_dir())?,
    };
    files.0.insert(folder).place(name)
}

/// Writes a file someone sent for another app to open.
pub fn write(name: &str, bytes: &[u8], cx: &mut App) -> Result<PathBuf> {
    let path = place(name, cx)?;
    write_private(&path, bytes)?;
    incoming::mark_from_internet(&path);
    seal(&path)?;
    Ok(path)
}

/// Writes a page Kastell made for the web browser.
pub fn write_page(name: &str, html: &str, cx: &mut App) -> Result<PathBuf> {
    let path = place(name, cx)?;
    write_private(&path, html.as_bytes())?;
    seal(&path)?;
    Ok(path)
}

/// Protects a file at a [`place`] from changes, once it is complete.
pub fn seal(path: &Path) -> Result<()> {
    let mut permissions = std::fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        permissions.set_mode(0o400);
    }
    #[cfg(not(unix))]
    permissions.set_readonly(true);
    std::fs::set_permissions(path, permissions)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

/// Removes the files of this run. Those another app keeps open (Windows)
/// stay until the next start.
pub fn remove_all(cx: &mut App) {
    if let Some(Folder { path, _lock }) = cx.default_global::<OpenFiles>().0.take() {
        drop(_lock);
        remove(&path);
    }
}

/// Removes what earlier runs left behind, in the background.
pub fn clean_up() {
    let started = std::thread::Builder::new().name("clean-up".into()).spawn(|| clean_up_in(&std::env::temp_dir()));
    if let Err(error) = started {
        tracing::warn!(%error, "could not start cleaning up opened files");
    }
}

fn clean_up_in(temp: &Path) {
    let entries = match std::fs::read_dir(temp) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(%error, "could not look for opened files of earlier runs");
            return;
        }
    };
    for entry in entries.flatten() {
        // Not a link: everyone can put one into the temporary directory.
        if entry.file_name().to_string_lossy().starts_with(PREFIX)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && is_left_behind(&entry.path())
        {
            remove(&entry.path());
        }
    }
    for old in OLD_FOLDERS {
        let old = temp.join(old);
        if old.symlink_metadata().is_ok_and(|data| data.is_dir()) {
            clean_up_old(&old);
        }
    }
}

/// Whether no running Kastell uses the folder.
fn is_left_behind(folder: &Path) -> bool {
    let lock = folder.join(LOCK);
    match lock.symlink_metadata() {
        Ok(data) if data.is_file() => {}
        // Kastell may be about to write the lock.
        _ => return is_older(folder, Duration::from_secs(60)),
    }
    match File::open(&lock).map(|lock| lock.try_lock()) {
        Ok(Err(TryLockError::WouldBlock)) => false,
        Ok(Ok(()) | Err(TryLockError::Error(_))) => true,
        Err(error) => {
            tracing::warn!(%error, "could not check a folder of opened files");
            false
        }
    }
}

fn is_older(path: &Path, age: Duration) -> bool {
    let changed = path.symlink_metadata().and_then(|data| data.modified()).ok();
    changed.and_then(|changed| changed.elapsed().ok()).is_some_and(|elapsed| elapsed > age)
}

fn remove(folder: &Path) {
    // Windows does not delete read-only files.
    #[cfg(windows)]
    for file in files_below(folder) {
        if let Ok(data) = file.symlink_metadata() {
            let mut permissions = data.permissions();
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(&file, permissions);
        }
    }
    if let Err(error) = std::fs::remove_dir_all(folder) {
        tracing::warn!(%error, "could not remove opened files; trying again at the next start");
    }
}

/// The files in a folder and the folders in it, as Kastell writes them.
fn files_below(folder: &Path) -> Vec<PathBuf> {
    let list = |folder: &Path| -> Vec<std::fs::DirEntry> {
        std::fs::read_dir(folder).map(|entries| entries.flatten().collect()).unwrap_or_default()
    };
    let mut files = Vec::new();
    for entry in list(folder) {
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => files.extend(list(&entry.path()).iter().map(|inner| inner.path())),
            Ok(_) => files.push(entry.path()),
            Err(_) => {}
        }
    }
    files.retain(|file| file.symlink_metadata().is_ok_and(|data| data.is_file()));
    files
}

/// Empties a folder of an earlier version. Files there could be changed, and
/// someone may have: such a file stays, but only for this user.
fn clean_up_old(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(error) = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)) {
            // Not this user's folder.
            tracing::info!(%error, "left a folder of opened files alone");
            return;
        }
    }
    let mut kept = 0;
    for file in files_below(folder) {
        if was_changed(&file) || std::fs::remove_file(&file).is_err() {
            kept += 1;
        }
    }
    // Only empty folders go.
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let _ = std::fs::remove_dir(entry.path());
    }
    let _ = std::fs::remove_dir(folder);
    if kept > 0 {
        tracing::info!(kept, folder = %folder.display(), "kept opened files that were changed or are in use");
    }
}

/// Whether a file was written again some time after it was created. Where
/// the system does not know, it counts as changed.
fn was_changed(file: &Path) -> bool {
    let Ok(data) = file.symlink_metadata() else { return true };
    let (Ok(created), Ok(modified)) = (data.created(), data.modified()) else { return true };
    modified > created + Duration::from_secs(5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        path.metadata().unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn files_are_private_and_never_share_a_folder() {
        let temp = tempfile::tempdir().unwrap();
        let folder = Folder::create(temp.path()).unwrap();
        let (a, b) = (folder.place("a.pdf").unwrap(), folder.place("a.pdf").unwrap());
        assert_ne!(a, b);
        write_private(&a, b"secret").unwrap();
        assert!(write_private(&a, b"other").is_err(), "an existing file is never written to");
        seal(&a).unwrap();
        assert_eq!(std::fs::read(&a).unwrap(), b"secret");
        assert!(a.metadata().unwrap().permissions().readonly());
        #[cfg(unix)]
        {
            assert_eq!(mode(&folder.path), 0o700);
            assert_eq!(mode(&a), 0o400);
        }
    }

    #[test]
    fn cleans_up_after_runs_that_ended() {
        let temp = tempfile::tempdir().unwrap();
        let running = Folder::create(temp.path()).unwrap();
        let ended = Folder::create(temp.path()).unwrap();
        for folder in [&running, &ended] {
            let file = folder.place("a.pdf").unwrap();
            write_private(&file, b"secret").unwrap();
            seal(&file).unwrap();
        }
        let Folder { path: ended, _lock } = ended;
        drop(_lock);
        let starting = temp.path().join(format!("{PREFIX}starting"));
        std::fs::create_dir(&starting).unwrap();
        let other = temp.path().join("other");
        std::fs::create_dir(&other).unwrap();

        clean_up_in(temp.path());
        assert!(running.path.exists(), "still in use");
        assert!(!ended.exists());
        assert!(starting.exists(), "just being made");
        assert!(other.exists());
    }

    #[cfg(unix)]
    #[test]
    fn follows_no_links() {
        let temp = tempfile::tempdir().unwrap();
        let mine = temp.path().join("mine");
        std::fs::create_dir(&mine).unwrap();
        std::fs::write(mine.join("letter.txt"), "x").unwrap();
        for name in [format!("{PREFIX}evil"), OLD_FOLDERS[0].to_owned()] {
            std::os::unix::fs::symlink(&mine, temp.path().join(name)).unwrap();
        }
        let old = temp.path().join(OLD_FOLDERS[1]);
        std::fs::create_dir(&old).unwrap();
        std::os::unix::fs::symlink(&mine, old.join("link")).unwrap();
        clean_up_in(temp.path());
        assert!(mine.join("letter.txt").exists());
    }

    #[test]
    fn empties_the_folders_of_earlier_versions_but_keeps_changes() {
        let temp = tempfile::tempdir().unwrap();
        let untouched = temp.path().join("kastell-attachments/blob-1/a.pdf");
        let edited = temp.path().join("kastell-attachments/blob-2/b.odt");
        let page = temp.path().join("kastell-browser/mail.html");
        for file in [&untouched, &edited, &page] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x").unwrap();
        }
        let later = std::time::SystemTime::now() + Duration::from_secs(600);
        File::options().write(true).open(&edited).unwrap().set_modified(later).unwrap();
        // Where the system keeps no creation time, everything stays.
        let knows_creation = untouched.metadata().unwrap().created().is_ok();

        clean_up_in(temp.path());
        assert!(edited.exists());
        assert_eq!(untouched.exists(), !knows_creation);
        assert_eq!(page.exists(), !knows_creation);
        #[cfg(unix)]
        assert_eq!(mode(&temp.path().join("kastell-attachments")), 0o700);
    }
}
