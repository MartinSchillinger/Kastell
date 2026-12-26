//! The sync engine keeps every account in step with its server.
//!
//! One task per account listens for push (or polls, as the account's
//! [`SyncSettings`](crate::account::SyncSettings) say), and runs a sync
//! round whenever something changed, the user asked for it with
//! [`SyncEngine::sync_now`], or a local change wants the server's view.
//! A round brings mail, folders, calendars and contacts up to date and
//! reports each part as a [`SyncEvent`]. User interfaces subscribe to the
//! events instead of driving syncs themselves, so that the window and the
//! tray share one set of connections.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use futures_util::FutureExt;
use tokio::sync::{broadcast, mpsc};

use crate::Error;
use crate::account::{Account, AccountId};
use crate::model::{Email, Mailbox};
use crate::service::Kastell;

/// How many message bodies one round fetches for the search index of
/// accounts whose server search is not used (IMAP).
const SEARCH_INDEX_BATCH: usize = 200;

/// Of how many old messages one round removes the bodies from the cache.
const TRIM_BATCH: usize = 500;

/// How many events wait for a slow listener before it misses some.
const EVENT_BUFFER: usize = 1024;

/// Why a round runs. A later reason wins over an earlier one when several
/// arrive together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SyncReason {
    /// The account was just started: catch up without announcing mail
    /// that arrived while Kastell was not running.
    Start,
    /// Kastell changed something itself and wants the server's view.
    Request,
    /// The server said something changed, or the poll interval passed.
    Remote,
    /// The user asked for it ("Sync now", F5).
    Manual,
}

/// A part of an account a round brings up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPart {
    Mail,
    Calendars,
    Contacts,
}

/// Which parts a round brings up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Parts {
    mail: bool,
    calendars: bool,
    contacts: bool,
}

impl Parts {
    const ALL: Self = Self { mail: true, calendars: true, contacts: true };

    fn only(part: SyncPart) -> Self {
        Self {
            mail: part == SyncPart::Mail,
            calendars: part == SyncPart::Calendars,
            contacts: part == SyncPart::Contacts,
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            mail: self.mail || other.mail,
            calendars: self.calendars || other.calendars,
            contacts: self.contacts || other.contacts,
        }
    }
}

/// What a round found out, as it happens.
#[derive(Debug, Clone)]
pub enum SyncEvent {
    /// A round began.
    Started { account: AccountId, reason: SyncReason },
    /// Mail and folders are up to date.
    Mail {
        account: AccountId,
        mailboxes: Vec<Mailbox>,
        /// New messages since the last round, for notifications.
        created: Vec<Email>,
        /// Whether `created` is worth announcing: not on the first round
        /// after start.
        announce: bool,
        /// Messages arrived, changed or went away since the last round:
        /// lists of this account should load again.
        changed: bool,
        /// The cache could not follow the changes one by one: reload
        /// listings.
        reset: bool,
        /// Folders other users share appeared or went away.
        shared_changed: bool,
    },
    /// Snoozed conversations came back to the inbox:
    /// [`Kastell::take_returned`] says which.
    Returned { account: AccountId },
    /// The calendars are up to date; `changed` if anything differs.
    Calendars { account: AccountId, changed: bool },
    /// The address books are up to date; `changed` if anything differs.
    Contacts { account: AccountId, changed: bool },
    /// Messages could not be sent as planned:
    /// [`Outbox::take_undelivered`](crate::service::Outbox::take_undelivered) says which.
    Undelivered { account: AccountId },
    /// A round ended. `errors` names the parts that failed.
    Finished { account: AccountId, reason: SyncReason, errors: Vec<(SyncPart, Arc<Error>)> },
}

impl SyncEvent {
    pub fn account(&self) -> AccountId {
        match self {
            Self::Started { account, .. }
            | Self::Mail { account, .. }
            | Self::Calendars { account, .. }
            | Self::Contacts { account, .. }
            | Self::Undelivered { account }
            | Self::Returned { account }
            | Self::Finished { account, .. } => *account,
        }
    }
}

/// Where an account's sync stands, for a status line or a spinning button.
#[derive(Debug, Clone, Default)]
pub struct SyncStatus {
    /// A round is running now.
    pub running: bool,
    /// When the last round ended without errors.
    pub last_synced: Option<SystemTime>,
    /// The first error of the last round, if it had one.
    pub error: Option<Arc<Error>>,
}

/// Keeps accounts in sync. One per app instance; cheap to share.
pub struct SyncEngine {
    core: Arc<Kastell>,
    runtime: tokio::runtime::Handle,
    events: broadcast::Sender<SyncEvent>,
    accounts: Mutex<HashMap<AccountId, Running>>,
    /// Sends the messages Kastell holds back for "Undo send".
    _outbox: AbortOnDrop,
    /// Brings snoozed conversations back.
    _snoozed: AbortOnDrop,
}

struct Running {
    triggers: mpsc::UnboundedSender<(SyncReason, Parts)>,
    status: Arc<Mutex<SyncStatus>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        // Ending the task drops the push receiver, which ends the watcher.
        self.task.abort();
    }
}

impl SyncEngine {
    /// An engine that runs its tasks on `runtime`.
    pub fn new(core: Arc<Kastell>, runtime: tokio::runtime::Handle) -> Arc<Self> {
        let left = core.clone();
        runtime.spawn(async move {
            if let Err(error) = left.delete_left_secrets() {
                // The user heard about it when the account was removed.
                tracing::warn!(%error, "secrets of removed accounts are still in the keychain");
            }
        });
        Arc::new_cyclic(|engine| Self {
            _outbox: AbortOnDrop(runtime.spawn(send_held(core.clone(), engine.clone()))),
            _snoozed: AbortOnDrop(runtime.spawn(return_snoozed(core.clone(), engine.clone()))),
            core,
            runtime,
            events: broadcast::channel(EVENT_BUFFER).0,
            accounts: Mutex::new(HashMap::new()),
        })
    }

    /// Events of every account from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<SyncEvent> {
        self.events.subscribe()
    }

    /// Starts keeping an account in sync, with a first round that catches
    /// up quietly. Does nothing if it runs already.
    pub fn start(&self, account: &Account) {
        let mut accounts = self.accounts.lock().expect("sync accounts");
        if accounts.get(&account.id).is_some_and(|r| !r.task.is_finished()) {
            return;
        }
        let (triggers, receiver) = mpsc::unbounded_channel();
        let _ = triggers.send((SyncReason::Start, Parts::ALL));
        let status = Arc::new(Mutex::new(SyncStatus::default()));
        let task =
            self.runtime.spawn(run(self.core.clone(), account.clone(), receiver, self.events.clone(), status.clone()));
        accounts.insert(account.id, Running { triggers, status, task });
    }

    /// Stops an account, for example after it was removed.
    pub fn stop(&self, id: AccountId) {
        self.accounts.lock().expect("sync accounts").remove(&id);
    }

    /// The accounts the engine keeps in sync.
    pub fn running(&self) -> Vec<AccountId> {
        self.accounts.lock().expect("sync accounts").keys().copied().collect()
    }

    /// Asks for one part of an account soon, after Kastell changed
    /// something there itself.
    pub fn request(&self, id: AccountId, part: SyncPart) {
        self.trigger(id, SyncReason::Request, Parts::only(part));
    }

    /// Syncs an account now, as the user asked: the push connection starts
    /// over too, in case it broke without anyone noticing (after standby,
    /// say).
    pub fn sync_now(&self, id: AccountId) {
        self.core.restart_watch(id);
        self.trigger(id, SyncReason::Manual, Parts::ALL);
    }

    /// [`Self::sync_now`] for every running account.
    pub fn sync_all_now(&self) {
        for id in self.running() {
            self.sync_now(id);
        }
    }

    /// Where an account's sync stands.
    pub fn status(&self, id: AccountId) -> SyncStatus {
        self.accounts
            .lock()
            .expect("sync accounts")
            .get(&id)
            .map(|r| r.status.lock().expect("sync status").clone())
            .unwrap_or_default()
    }

    fn trigger(&self, id: AccountId, reason: SyncReason, parts: Parts) {
        if let Some(running) = self.accounts.lock().expect("sync accounts").get(&id) {
            let _ = running.triggers.send((reason, parts));
        }
    }
}

/// The task of one account: listens for changes and runs rounds.
async fn run(
    core: Arc<Kastell>,
    account: Account,
    mut triggers: mpsc::UnboundedReceiver<(SyncReason, Parts)>,
    events: broadcast::Sender<SyncEvent>,
    status: Arc<Mutex<SyncStatus>>,
) {
    let id = account.id;
    let (push, mut pushes) = mpsc::unbounded_channel::<AccountId>();
    let watcher = tokio::spawn({
        let core = core.clone();
        async move { core.watch(account, push).await }
    });
    let _watcher = AbortOnDrop(watcher);
    loop {
        let (mut reason, mut parts) = tokio::select! {
            trigger = triggers.recv() => match trigger {
                Some(trigger) => trigger,
                None => return,
            },
            Some(_) = pushes.recv() => (SyncReason::Remote, Parts::ALL),
            () = core.found_unreadable(id) => (SyncReason::Request, Parts::ALL),
        };
        // Several triggers often arrive together: one round for all.
        while let Ok((next, more)) = triggers.try_recv() {
            reason = reason.max(next);
            parts = parts.union(more);
        }
        while pushes.try_recv().is_ok() {
            reason = reason.max(SyncReason::Remote);
            parts = Parts::ALL;
        }
        // Settings may have changed since the account was started.
        let account = match core.store().account(id) {
            Ok(Some(account)) => account,
            Ok(None) => return,
            // The user hears about it, and the next round tries again.
            Err(error) => {
                finish(id, reason, vec![(SyncPart::Mail, Arc::new(error))], &events, &status);
                continue;
            }
        };
        if let Err(error) = core.refetch_unreadable(id) {
            // The user knows that something is missing; the next start tries again.
            tracing::warn!(%error, account = %id, "could not make room to fetch unreadable entries again");
        }
        // After a crash the account must still be synced the next time.
        let round = AssertUnwindSafe(round(&core, &account, reason, parts, &events, &status));
        if round.catch_unwind().await.is_err() {
            finish(id, reason, vec![(SyncPart::Mail, Arc::new(Error::Crashed))], &events, &status);
        }
    }
}

/// Sends the messages Kastell holds back, each when it is due, for as long
/// as the engine runs.
async fn send_held(core: Arc<Kastell>, engine: Weak<SyncEngine>) {
    loop {
        if core.outbox().note_interrupted().unwrap_or(false)
            && let Some(engine) = engine.upgrade()
        {
            for account in engine.running() {
                let _ = engine.events.send(SyncEvent::Undelivered { account });
            }
        }
        for message in core.outbox().wait_for_due().await {
            let (core, engine, account) = (core.clone(), engine.clone(), message.account);
            // Side by side: one slow server does not hold up the others.
            tokio::spawn(async move {
                let sent = core.deliver_held(message).await;
                let Some(engine) = engine.upgrade() else { return };
                if sent {
                    engine.request(account, SyncPart::Mail);
                } else {
                    let _ = engine.events.send(SyncEvent::Undelivered { account });
                }
            });
        }
    }
}

/// Brings snoozed conversations back when their time has come, for as long as
/// the engine runs. What was due while Kastell did not run comes back first.
async fn return_snoozed(core: Arc<Kastell>, engine: Weak<SyncEngine>) {
    /// Without a connection they come back as they were known here.
    const CHECK: Duration = Duration::from_secs(10);
    loop {
        let returned = async {
            let due = core.due_snoozed(&jiff::ZonedDateTime::now())?;
            let accounts: Vec<Account> = core.accounts()?.into_iter().filter(|a| due.contains(&a.id)).collect();
            // What was moved or deleted in another program must not come back.
            let checks = accounts.iter().map(async |account| {
                match tokio::time::timeout(CHECK, core.check_snoozed(account)).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => {
                        tracing::info!(%error, account = %account.id, "snoozed mail comes back unchecked")
                    }
                    Err(_) => tracing::info!(account = %account.id, "snoozed mail comes back unchecked"),
                }
            });
            futures_util::future::join_all(checks).await;
            for account in due {
                if core.return_due(account, &jiff::ZonedDateTime::now())?
                    && let Some(engine) = engine.upgrade()
                {
                    let _ = engine.events.send(SyncEvent::Returned { account });
                }
            }
            Ok::<(), Error>(())
        };
        if let Err(error) = returned.await {
            // They are still in the database, and the next turn tries again.
            tracing::warn!(%error, "could not bring snoozed mail back");
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        core.wait_for_snoozed().await;
    }
}

/// Looks after the snoozed conversations of an account in a round, if
/// anything about them may have changed. Returns whether lists have to be
/// loaded again. An error is no reason to stop the round: the next one tries
/// again.
async fn check_snoozed(core: &Kastell, account: &Account, changed: bool) -> bool {
    let result = async {
        if !changed && !core.has_unchecked_snoozed(account.id)? {
            return Ok(false);
        }
        core.check_snoozed(account).await
    };
    result.await.unwrap_or_else(|error: Error| {
        tracing::warn!(%error, account = %account.id, "could not check the snoozed mail");
        false
    })
}

/// One round: mail, calendars and contacts side by side.
async fn round(
    core: &Arc<Kastell>,
    account: &Account,
    reason: SyncReason,
    parts: Parts,
    events: &broadcast::Sender<SyncEvent>,
    status: &Mutex<SyncStatus>,
) {
    let id = account.id;
    status.lock().expect("sync status").running = true;
    let _ = events.send(SyncEvent::Started { account: id, reason });
    let features = account.features();
    let mail = async {
        if !features.mail || !parts.mail {
            return Ok(());
        }
        let changes = core.sync_changes(account).await?;
        let changed = changes.reset
            || !changes.created.is_empty()
            || !changes.changed.is_empty()
            || !changes.destroyed.is_empty();
        let asked = matches!(reason, SyncReason::Start | SyncReason::Manual);
        let changed = check_snoozed(core, account, changed || asked).await || changed;
        core.outbox().retry_delayed(account.id);
        core.upload_kept_drafts(account).await;
        let mailboxes = core.sync_mailboxes(account).await?;
        if !features.server_search {
            tokio::spawn(fill_search_index(core.clone(), account.clone()));
        }
        tokio::spawn(trim_cache(core.clone(), id));
        let shared_changed = if features.folder_sharing {
            core.sync_shared_accounts(account).await.unwrap_or_else(|error| {
                tracing::warn!(%error, account = %id, "could not look for shared folders");
                false
            })
        } else {
            false
        };
        let _ = events.send(SyncEvent::Mail {
            account: id,
            mailboxes,
            changed,
            created: changes.created,
            announce: reason != SyncReason::Start,
            reset: changes.reset,
            shared_changed,
        });
        Ok(())
    };
    let calendars = async {
        if !features.calendars || !parts.calendars {
            return Ok(());
        }
        let changed = core.sync_calendars(account).await?;
        let _ = events.send(SyncEvent::Calendars { account: id, changed });
        Ok(())
    };
    let contacts = async {
        if !features.contacts || !parts.contacts {
            return Ok(());
        }
        let changed = core.sync_contacts(account).await?;
        let _ = events.send(SyncEvent::Contacts { account: id, changed });
        Ok(())
    };
    let (mail, calendars, contacts): (crate::Result<()>, crate::Result<()>, crate::Result<()>) =
        tokio::join!(mail, calendars, contacts);
    let errors: Vec<(SyncPart, Arc<Error>)> =
        [(SyncPart::Mail, mail), (SyncPart::Calendars, calendars), (SyncPart::Contacts, contacts)]
            .into_iter()
            .filter_map(|(part, result)| result.err().map(|error| (part, Arc::new(error))))
            .collect();
    finish(id, reason, errors, events, status);
}

/// Ends a round: notes how it went and tells everybody who listens.
fn finish(
    id: AccountId,
    reason: SyncReason,
    errors: Vec<(SyncPart, Arc<Error>)>,
    events: &broadcast::Sender<SyncEvent>,
    status: &Mutex<SyncStatus>,
) {
    for (part, error) in &errors {
        tracing::warn!(%error, account = %id, ?part, ?reason, "sync failed");
    }
    {
        let mut status = status.lock().expect("sync status");
        status.running = false;
        status.error = errors.first().map(|(_, error)| error.clone());
        if errors.is_empty() {
            status.last_synced = Some(SystemTime::now());
        }
    }
    let _ = events.send(SyncEvent::Finished { account: id, reason, errors });
}

/// Fetches the texts of cached mail for the search index, a little at a
/// time and without holding up the round.
async fn fill_search_index(core: Arc<Kastell>, account: Account) {
    match core.fill_search_index(&account, SEARCH_INDEX_BATCH).await {
        Ok(0) => {}
        Ok(count) => tracing::debug!(count, "search index filled"),
        Err(error) => tracing::warn!(%error, "filling the search index failed"),
    }
}

/// Makes room in the cache, a little at a time like [`fill_search_index`].
async fn trim_cache(core: Arc<Kastell>, account: AccountId) {
    match core.trim_cache(account, TRIM_BATCH).await {
        Ok(0) => {}
        Ok(count) => tracing::debug!(count, "removed the bodies of old messages from the cache"),
        // The cache stays larger than it has to be until the next round.
        Err(error) => tracing::warn!(%error, "making room in the cache failed"),
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_reasons_win() {
        assert!(SyncReason::Manual > SyncReason::Remote);
        assert!(SyncReason::Remote > SyncReason::Request);
        assert!(SyncReason::Request > SyncReason::Start);
    }

    #[test]
    fn parts_add_up() {
        let both = Parts::only(SyncPart::Mail).union(Parts::only(SyncPart::Contacts));
        assert_eq!(both, Parts { mail: true, calendars: false, contacts: true });
        assert_eq!(both.union(Parts::ALL), Parts::ALL);
    }

    #[tokio::test]
    async fn unknown_accounts_have_no_status() {
        let store = crate::store::Store::open_in_memory().unwrap();
        let core = Kastell::new(reqwest::Client::new(), store, Arc::new(crate::secrets::MemoryStore::default()));
        let engine = SyncEngine::new(Arc::new(core), tokio::runtime::Handle::current());
        let id = AccountId::new();
        engine.sync_now(id);
        let status = engine.status(id);
        assert!(!status.running && status.last_synced.is_none() && status.error.is_none());
        assert!(engine.running().is_empty());
    }

    /// A database that cannot be read for a moment does not end the sync of
    /// an account for good, and the user hears about it.
    #[tokio::test]
    async fn goes_on_after_the_database_failed() {
        use crate::account::{AuthMethod, EmailAddress};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        let account = Account::jmap(
            EmailAddress::parse("ada@example.org").unwrap(),
            "http://127.0.0.1:9/jmap/session".parse().unwrap(),
            AuthMethod::Password { username: "ada".into() },
        );
        let store = crate::store::Store::open(&path).unwrap();
        store.save_account(&account).unwrap();
        let secrets = Arc::new(crate::secrets::MemoryStore::default());
        let core = Arc::new(Kastell::new(reqwest::Client::new(), store, secrets));
        let engine = SyncEngine::new(core, tokio::runtime::Handle::current());
        let mut events = engine.subscribe();
        let mut finished = async |reason| {
            let waited = tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    match events.recv().await.unwrap() {
                        SyncEvent::Finished { reason: ended, errors, .. } if ended == reason => return errors,
                        _ => {}
                    }
                }
            });
            waited.await.expect("the round ends")
        };
        engine.start(&account);
        finished(SyncReason::Start).await;

        let database = rusqlite::Connection::open(&path).unwrap();
        database.execute_batch("ALTER TABLE accounts RENAME TO hidden").unwrap();
        engine.sync_now(account.id);
        let errors = finished(SyncReason::Manual).await;
        assert!(matches!(&*errors[0].1, Error::Database(_)), "{errors:?}");
        assert!(engine.status(account.id).error.is_some());

        database.execute_batch("ALTER TABLE hidden RENAME TO accounts").unwrap();
        engine.sync_now(account.id);
        let errors = finished(SyncReason::Manual).await;
        assert!(errors.iter().all(|(_, error)| !matches!(&**error, Error::Database(_))), "{errors:?}");
    }

    /// A broken entry of the cache comes back from the server, without the
    /// user doing anything, and is asked for once.
    #[tokio::test]
    async fn fetches_unreadable_contacts_again() {
        use crate::account::{AuthMethod, EmailAddress};
        use crate::secrets::{MemoryStore, SecretKind, SecretStore};
        use serde_json::{Value, json};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "capabilities": {"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:contacts": {}},
                "accounts": {"b": {"name": "ada", "isPersonal": true}},
                "primaryAccounts": {"urn:ietf:params:jmap:contacts": "b"},
                "username": "ada", "apiUrl": "/jmap/", "state": "1"
            })))
            .mount(&server)
            .await;
        // Only contacts work here; the rest of a round fails.
        Mock::given(method("POST"))
            .respond_with(|request: &Request| {
                let body: Value = request.body_json().unwrap();
                let answers: Vec<Value> = body["methodCalls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|call| {
                        let card = |id: &str| json!({"id": id, "addressBookIds": {"book": true}, "name": {"full": id}});
                        let answer = match call[0].as_str().unwrap() {
                            "AddressBook/get" => json!({"state": "1", "list": [{"id": "book", "name": "Book"}]}),
                            "ContactCard/get" if call[1]["ids"].is_null() => {
                                json!({"state": "1", "list": [card("c1"), card("c2")]})
                            }
                            "ContactCard/get" => json!({"state": "1", "list": []}),
                            "ContactCard/changes" => json!({"oldState": "1", "newState": "1", "hasMoreChanges": false,
                                                            "created": [], "updated": [], "destroyed": []}),
                            _ => return json!(["error", {"type": "unknownMethod"}, call[2]]),
                        };
                        json!([call[0], answer, call[2]])
                    })
                    .collect();
                ResponseTemplate::new(200).set_body_json(json!({"methodResponses": answers, "sessionState": "1"}))
            })
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        let account = Account::jmap(
            EmailAddress::parse("ada@example.org").unwrap(),
            format!("{}/jmap/session", server.uri()).parse().unwrap(),
            AuthMethod::Password { username: "ada".into() },
        );
        let secrets = Arc::new(MemoryStore::default());
        secrets.set(account.id, SecretKind::Password, &uuid::Uuid::new_v4().to_string()).unwrap();
        let store = crate::store::Store::open(&path).unwrap();
        store.save_account(&account).unwrap();
        let core = Arc::new(Kastell::new(reqwest::Client::new(), store, secrets));
        let engine = SyncEngine::new(core.clone(), tokio::runtime::Handle::current());
        let mut events = engine.subscribe();
        let mut contacts_changed = async || {
            let waited = tokio::time::timeout(std::time::Duration::from_secs(20), async {
                while !matches!(events.recv().await.unwrap(), SyncEvent::Contacts { changed: true, .. }) {}
            });
            waited.await.expect("the contacts are fetched");
        };
        engine.start(&account);
        contacts_changed().await;
        assert_eq!(core.cached_contacts(account.id).unwrap().len(), 2);

        let changed = rusqlite::Connection::open(&path)
            .unwrap()
            .execute("UPDATE contacts SET data = '{' WHERE id = 'c1'", [])
            .unwrap();
        assert_eq!(changed, 1);
        assert_eq!(core.cached_contacts(account.id).unwrap().len(), 1, "the other one still shows");
        contacts_changed().await;
        assert_eq!(core.cached_contacts(account.id).unwrap().len(), 2, "it is back");
    }
}
