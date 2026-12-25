//! Opening the database: bringing it to this version's schema, with a copy
//! of the old state next to it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};

use super::{MIGRATIONS, SEARCH_INDEX_VERSION, index_all};
use crate::{Error, Result, private_file};

/// How long opening waits for another Kastell that updates the same
/// database right now. Copying and indexing a large one takes its time.
const UPDATE_WAIT: Duration = Duration::from_secs(120);

/// How long the copy from before an update is kept. It holds mail, so it
/// does not stay for good.
const KEEP_BACKUP: Duration = Duration::from_secs(30 * 24 * 60 * 60);

fn version_of(conn: &Connection) -> Result<usize> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(usize::try_from(version).unwrap_or(0))
}

/// Whether the schema is up to date. Fails if a newer Kastell wrote it: this
/// version does not know what it would break.
fn is_current(conn: &Connection) -> Result<bool> {
    let found = version_of(conn)?;
    if found > MIGRATIONS.len() {
        return Err(Error::DatabaseTooNew { found, known: MIGRATIONS.len() });
    }
    Ok(found == MIGRATIONS.len())
}

/// Prepares a new connection to the database at `path` (`None` in memory).
/// The desktop app and the MCP server may do that at the same moment.
pub(super) fn prepare(conn: &Connection, path: Option<&Path>) -> Result<()> {
    conn.busy_timeout(UPDATE_WAIT)?;
    let current = is_current(conn)?;
    use_wal(conn)?;
    if !current {
        migrate(conn, path)?;
    }
    if let Some(path) = path {
        remove_backups(path, |age| age > KEEP_BACKUP).unwrap_or_else(|error| {
            // Tried again at every start.
            tracing::warn!(%error, "could not remove an old copy of the database");
        });
    }
    Ok(())
}

/// Turns on the write-ahead log, which a database keeps from then on.
/// SQLite does not wait here while somebody else does the same.
fn use_wal(conn: &Connection) -> Result<()> {
    let started = Instant::now();
    loop {
        match conn.pragma_update(None, "journal_mode", "WAL") {
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == ErrorCode::DatabaseBusy && started.elapsed() < UPDATE_WAIT =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return Ok(result?),
        }
    }
}

/// Runs the missing migrations, all of them or none.
fn migrate(conn: &Connection, path: Option<&Path>) -> Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // Only now nobody else can change it. Another process may have updated
    // the database while this one waited.
    if is_current(&tx)? {
        return Ok(());
    }
    let version = version_of(&tx)?;
    if version > 0
        && let Some(path) = path
        && let Err(error) = back_up(path, version)
    {
        // For example because the disk is full. The copy is only for
        // mistakes in a migration: one that fails changes nothing.
        tracing::warn!(%error, "updating the database without a copy of the old one");
    }
    for migration in &MIGRATIONS[version..] {
        tx.execute_batch(migration)?;
    }
    if version > 0 && version < SEARCH_INDEX_VERSION {
        index_all(&tx)?;
    }
    tx.pragma_update(None, "user_version", i64::try_from(MIGRATIONS.len()).unwrap_or(i64::MAX))?;
    tx.commit()?;
    Ok(())
}

/// What the names of the copies of a database start with.
fn backup_prefix(path: &Path) -> OsString {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".before-update-v");
    name
}

/// Copies the database as it was last committed next to it, in place of
/// older copies. The caller holds the write lock, so nothing changes
/// meanwhile.
fn back_up(path: &Path, version: usize) -> Result<PathBuf> {
    let mut name = backup_prefix(path);
    name.push(version.to_string());
    let backup = path.with_file_name(&name);
    name.push(".part");
    let part = path.with_file_name(name);
    let copied = copy(path, &part).and_then(|()| Ok(std::fs::rename(&part, &backup)?));
    if let Err(error) = copied {
        std::fs::remove_file(&part).ok(); // the error that matters is the first one
        return Err(error);
    }
    remove_files(path, |file, _| file != backup)?;
    Ok(backup)
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    private_file::create(to)?;
    let source = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let mut target = Connection::open(to)?;
    rusqlite::backup::Backup::new(&source, &mut target)?.run_to_completion(1000, Duration::ZERO, None)?;
    Ok(())
}

/// Removes the copies of the database at `path` whose age `remove` picks.
pub(super) fn remove_backups(path: &Path, remove: impl Fn(Duration) -> bool) -> Result<()> {
    remove_files(path, |_, age| remove(age))
}

fn remove_files(path: &Path, remove: impl Fn(&Path, Duration) -> bool) -> Result<()> {
    let prefix = backup_prefix(path);
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_name().as_encoded_bytes().starts_with(prefix.as_encoded_bytes()) {
            continue;
        }
        let changed = entry.metadata()?.modified()?;
        let age = SystemTime::now().duration_since(changed).unwrap_or_default();
        if remove(&entry.path(), age) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Account, AuthMethod, EmailAddress, Server};
    use crate::store::Store;

    fn account() -> Account {
        let server = Server::Jmap { session_url: "https://mail.example.org/jmap/session".parse().unwrap() };
        let email = EmailAddress::parse("ada@example.org").unwrap();
        Account::new(email, server, AuthMethod::Password { username: "ada".into() })
    }

    /// A database as Kastell left it at schema `version`, with an account.
    fn old_database(path: &Path, version: usize) -> Account {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        MIGRATIONS[..version].iter().for_each(|migration| conn.execute_batch(migration).unwrap());
        conn.pragma_update(None, "user_version", i64::try_from(version).unwrap()).unwrap();
        let account = account();
        let data = serde_json::to_string(&account).unwrap();
        conn.execute("INSERT INTO accounts VALUES (?1, 0, ?2)", [account.id.to_string(), data]).unwrap();
        account
    }

    fn files(folder: &Path) -> Vec<String> {
        let name = |entry: std::io::Result<std::fs::DirEntry>| entry.unwrap().file_name().into_string().unwrap();
        let mut names: Vec<_> = std::fs::read_dir(folder).unwrap().map(name).collect();
        names.retain(|name| !name.ends_with("-wal") && !name.ends_with("-shm"));
        names.sort();
        names
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_database_and_its_copies() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let modes = || {
            let mode = |entry: std::fs::DirEntry| entry.metadata().unwrap().permissions().mode() & 0o777;
            std::fs::read_dir(dir.path()).unwrap().map(|entry| mode(entry.unwrap())).collect::<Vec<_>>()
        };
        // As an older Kastell left it.
        let path = dir.path().join("kastell.db");
        old_database(&path, MIGRATIONS.len() - 1);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(modes().len() > 2, "with the copy and the log");
        assert!(modes().iter().all(|mode| *mode == 0o600), "{:?}", modes());
        assert_eq!(store.accounts().unwrap().len(), 1);
        drop(store);

        let new = tempfile::tempdir().unwrap();
        let _store = Store::open(&new.path().join("kastell.db")).unwrap();
        for entry in std::fs::read_dir(new.path()).unwrap() {
            assert_eq!(entry.unwrap().metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn many_can_open_a_new_or_old_database_at_once() {
        for version in [0, 1, 10, MIGRATIONS.len() - 1] {
            for _ in 0..10 {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("kastell.db");
                if version > 0 {
                    old_database(&path, version);
                }
                let start = std::sync::Barrier::new(4);
                std::thread::scope(|scope| {
                    let open = || {
                        start.wait();
                        Store::open(&path).map(|store| (store.schema_version().unwrap(), store.accounts().unwrap()))
                    };
                    let all: Vec<_> = (0..4).map(|_| scope.spawn(open)).collect();
                    for opened in all {
                        let (found, accounts) = opened.join().unwrap().expect("the database opens");
                        assert_eq!((found, accounts.len()), (MIGRATIONS.len(), version.min(1)));
                    }
                });
            }
        }
    }

    #[test]
    fn refuses_a_database_from_a_newer_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        Store::open(&path).unwrap().save_account(&account()).unwrap();
        let newer = MIGRATIONS.len() + 1;
        Connection::open(&path).unwrap().pragma_update(None, "user_version", i64::try_from(newer).unwrap()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let error = Store::open(&path).err().expect("refused");
        assert!(matches!(error, Error::DatabaseTooNew { found, .. } if found == newer), "{error:?}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "nothing was changed");
    }

    #[test]
    fn keeps_a_copy_from_before_the_last_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        // A new database has nothing to keep.
        drop(Store::open(&path).unwrap());
        assert_eq!(files(dir.path()), ["kastell.db"]);
        std::fs::remove_file(&path).unwrap();

        let old = MIGRATIONS.len() - 1;
        let account = old_database(&path, old);
        for leftover in ["kastell.db.before-update-v2", "kastell.db.before-update-v3.part", "other.db"] {
            std::fs::write(dir.path().join(leftover), "old").unwrap();
        }
        let store = Store::open(&path).unwrap();
        let backup = format!("kastell.db.before-update-v{old}");
        assert_eq!(files(dir.path()), ["kastell.db", &backup, "other.db"]);
        let copy = Connection::open(dir.path().join(&backup)).unwrap();
        assert_eq!(version_of(&copy).unwrap(), old);
        let data: String = copy.query_row("SELECT data FROM accounts", [], |row| row.get(0)).unwrap();
        assert_eq!(serde_json::from_str::<Account>(&data).unwrap(), account);
        drop(copy);

        // It can be put back and goes through the update again.
        drop(store);
        std::fs::copy(dir.path().join(&backup), &path).unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(store.accounts().unwrap(), std::slice::from_ref(&account));
        // Deleting an account deletes it from the copy too, with all of it.
        store.delete_account(account.id).unwrap();
        assert_eq!(files(dir.path()), ["kastell.db", "other.db"]);
    }

    #[test]
    fn copies_do_not_stay_for_good() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        old_database(&path, 1);
        drop(Store::open(&path).unwrap());
        let backup = dir.path().join("kastell.db.before-update-v1");
        let age = |days: u32| {
            let time = SystemTime::now() - Duration::from_secs(24 * 60 * 60) * days;
            std::fs::File::options().write(true).open(&backup).unwrap().set_modified(time).unwrap();
        };
        age(29);
        drop(Store::open(&path).unwrap());
        assert!(backup.exists());
        age(31);
        drop(Store::open(&path).unwrap());
        assert!(!backup.exists());
    }

    /// Quitting or a crash halfway: the database is as it was.
    #[test]
    fn an_update_that_fails_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        old_database(&path, 3);
        // In the way of a later migration.
        Connection::open(&path).unwrap().execute_batch("CREATE TABLE files (id TEXT)").unwrap();
        assert!(Store::open(&path).is_err());
        let conn = Connection::open(&path).unwrap();
        assert_eq!(version_of(&conn).unwrap(), 3);
        let tables = "SELECT count(*) FROM sqlite_schema WHERE name IN ('mcp_access', 'contacts')";
        assert_eq!(conn.query_row(tables, [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    }
}
