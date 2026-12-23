//! Global app state and the bridge between GPUI and the async core.

use std::future::Future;
use std::sync::Arc;

use kastell_core::http::{self, HttpOptions};
use kastell_core::secrets::{KeychainStore, MemoryStore, SecretStore};
use kastell_core::service::Kastell;
use kastell_core::store::Store;
use kastell_core::sync::SyncEngine;

/// Shared state, stored as a GPUI global.
#[derive(Clone)]
pub struct AppState {
    pub core: Arc<Kastell>,
    /// Keeps the accounts in sync, for the window and the tray alike.
    pub sync: Arc<SyncEngine>,
    /// Where to look for new versions; `None` turns update checks off.
    pub updates: Option<crate::update::UpdateSource>,
    runtime: Arc<tokio::runtime::Runtime>,
}

impl gpui_kit::Global for AppState {}

impl AppState {
    /// Opens the database in the user's data directory and uses the system keychain.
    pub fn load() -> kastell_core::Result<Self> {
        let store = Store::open(&kastell_core::store::default_path())?;
        let mut state = Self::with(store, Arc::new(KeychainStore::new()), &HttpOptions::default())?;
        // Developer builds and KASTELL_NO_UPDATES=1 never look for updates.
        if !cfg!(debug_assertions) && std::env::var_os("KASTELL_NO_UPDATES").is_none() {
            state.updates = Some(crate::update::UpdateSource::official());
        }
        Ok(state)
    }

    /// An in-memory state for tests.
    pub fn in_memory() -> Self {
        Self::in_memory_with(HttpOptions::default())
    }

    /// An in-memory state with custom HTTP options, for tests against a
    /// local server with a self-signed certificate.
    pub fn in_memory_with(http: HttpOptions) -> Self {
        let store = Store::open_in_memory().expect("in-memory database");
        Self::with(store, Arc::new(MemoryStore::default()), &http).expect("state")
    }

    /// An in-memory state with accounts saved as they are, without asking
    /// any server, for tests.
    pub fn in_memory_with_accounts(accounts: &[kastell_core::account::Account]) -> Self {
        Self::in_memory_with_store(|store| {
            for account in accounts {
                store.save_account(account).expect("account saved");
            }
        })
    }

    /// An in-memory state whose database `fill` prepares, for tests.
    pub fn in_memory_with_store(fill: impl FnOnce(&Store)) -> Self {
        let store = Store::open_in_memory().expect("in-memory database");
        fill(&store);
        Self::with_store(store)
    }

    /// A state over any database, without secrets, for tests.
    pub fn with_store(store: Store) -> Self {
        Self::with(store, Arc::new(MemoryStore::default()), &HttpOptions::default()).expect("state")
    }

    fn with(store: Store, secrets: Arc<dyn SecretStore>, http: &HttpOptions) -> kastell_core::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("kastell-core")
            .enable_all()
            .build()?;
        let core = Kastell::new(http::client(http)?, store, secrets).accepting_invalid_certs(http.accept_invalid_certs);
        let core = Arc::new(core);
        let sync = SyncEngine::new(core.clone(), runtime.handle().clone());
        Ok(Self { core, sync, updates: None, runtime: Arc::new(runtime) })
    }

    /// The Tokio runtime the core runs on.
    pub fn runtime(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    /// Runs a core future on the Tokio runtime. The returned future can be
    /// awaited from GPUI tasks, which do not run on Tokio.
    pub fn run<T: Send + 'static>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
    ) -> impl Future<Output = T> + 'static {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut sender = QuietSender(Some(tx));
        self.runtime.spawn(async move {
            let value = future.await;
            if let Some(tx) = sender.0.take() {
                let _ = tx.send(value);
            }
        });
        async move { rx.await.expect("core task was cancelled") }
    }
}

/// Running core work for a view: the one way views reach the async core.
pub trait CoreTask<V: 'static> {
    /// Runs `work` with the core on its runtime, then `then` with the
    /// result on the view, unless the view is gone by then.
    fn core_task<T, F>(
        &mut self,
        work: impl FnOnce(Arc<Kastell>) -> F,
        then: impl FnOnce(&mut V, T, &mut gpui_kit::Context<V>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static;

    /// Like [`Self::core_task`] for work that may fail: on success `then`
    /// gets the value, on failure the error is shown as the toast `key`
    /// (a translation with a `details` argument) and logged.
    fn core_try<T, F>(
        &mut self,
        work: impl FnOnce(Arc<Kastell>) -> F,
        key: &'static str,
        then: impl FnOnce(&mut V, T, &mut gpui_kit::Context<V>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = kastell_core::Result<T>> + Send + 'static,
    {
        self.core_task(work, move |view, result, cx| match result {
            Ok(value) => then(view, value, cx),
            Err(error) => crate::toast::failed(key, &error, cx),
        });
    }

    /// Like [`Self::core_task`] for results that need the window, for
    /// example to make input fields.
    fn core_task_in<T, F>(
        &mut self,
        window: &gpui_kit::Window,
        work: impl FnOnce(Arc<Kastell>) -> F,
        then: impl FnOnce(&mut V, T, &mut gpui_kit::Window, &mut gpui_kit::Context<V>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static;
}

impl<V: 'static> CoreTask<V> for gpui_kit::Context<'_, V> {
    fn core_task<T, F>(
        &mut self,
        work: impl FnOnce(Arc<Kastell>) -> F,
        then: impl FnOnce(&mut V, T, &mut gpui_kit::Context<V>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        let state = self.global::<AppState>().clone();
        let task = state.run(work(state.core.clone()));
        self.spawn(async move |this, cx| {
            let value = task.await;
            this.update(cx, |view, cx| then(view, value, cx)).ok();
        })
        .detach();
    }

    fn core_task_in<T, F>(
        &mut self,
        window: &gpui_kit::Window,
        work: impl FnOnce(Arc<Kastell>) -> F,
        then: impl FnOnce(&mut V, T, &mut gpui_kit::Window, &mut gpui_kit::Context<V>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        let state = self.global::<AppState>().clone();
        let task = state.run(work(state.core.clone()));
        self.spawn_in(window, async move |this, cx| {
            let value = task.await;
            this.update_in(cx, |view, window, cx| then(view, value, window, cx)).ok();
        })
        .detach();
    }
}

/// Holds the sender of a core result. Tasks are only cancelled when the
/// runtime shuts down with the app; dropping the sender then would wake the
/// waiting GPUI task from a Tokio thread while GPUI is shutting down too.
/// So a sender that never sent is leaked instead, and nobody is woken.
struct QuietSender<T>(Option<tokio::sync::oneshot::Sender<T>>);

impl<T> Drop for QuietSender<T> {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            std::mem::forget(tx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_bridges_tokio_futures() {
        let state = AppState::in_memory();
        let value = futures_lite_block_on(state.run(async {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            42
        }));
        assert_eq!(value, 42);
        assert!(state.core.accounts().unwrap().is_empty());
    }

    /// Polls a future to completion on the current thread without Tokio,
    /// like GPUI's executor would.
    fn futures_lite_block_on<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let waker = std::task::Waker::noop();
        let mut context = std::task::Context::from_waker(waker);
        loop {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}
