//! The database as the parts of the service share it.

use super::*;

/// The local store behind its locks.
pub(crate) struct Database {
    store: Mutex<Store>,
    /// Who waits for `store` right now, so that a sync lets them go first.
    waiting: Counter,
    /// A read-only connection to the same file, so that the
    /// interface stays quick while a large sync holds `store`.
    reader: Option<Mutex<Store>>,
}

impl Database {
    pub(crate) fn new(store: Store) -> Self {
        // Without a second connection, reads share the writer.
        let reader = store.reader().ok().flatten().map(Mutex::new);
        Self { store: Mutex::new(store), waiting: Counter::default(), reader }
    }

    pub(crate) fn store(&self) -> MutexGuard<'_, Store> {
        let _waiting = self.waiting.begin();
        self.store.lock().expect("store mutex poisoned")
    }

    /// The connection for reads that the user waits for: it does not wait
    /// while a sync writes. Everything the interface reads belongs here.
    /// Never call [`Self::store`] while holding it: in memory it is the same.
    pub(crate) fn reads(&self) -> MutexGuard<'_, Store> {
        match &self.reader {
            Some(reader) => reader.lock().expect("reader mutex poisoned"),
            None => self.store(),
        }
    }

    /// Runs a large write (a page of mail, a batch of bodies) so that
    /// the runtime moves its other tasks to other threads while this one
    /// waits for the database.
    pub(crate) fn write_large<T>(&self, write: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        let multi_thread = tokio::runtime::Handle::try_current()
            .is_ok_and(|handle| handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
        if multi_thread { tokio::task::block_in_place(|| write(&self.store())) } else { write(&self.store()) }
    }

    /// Waits while somebody else waits for the database. The lock itself
    /// does not care who came first.
    pub(crate) async fn let_others_go_first(&self) {
        while self.waiting.is_busy() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }
}
