//! Undo send for accounts whose server cannot hold a message back (IMAP and
//! Microsoft): Kastell holds it back itself. The message waits in the
//! database, so quitting Kastell meanwhile does not lose it, and as a copy
//! in drafts, so it is never only here.

use std::time::Duration;

use super::*;
use crate::backend::DeliveryError;
use crate::store::{OutboxEntry, Undelivered};

/// The prefix of submission ids of messages Kastell holds back itself.
const HELD: &str = "held:";

/// How long sending may take before Kastell assumes that it was
/// interrupted. Only counts when the sending Kastell is gone.
const INTERRUPTED_AFTER: Duration = Duration::from_secs(180);

/// A message sent this long after its time was held up: Kastell was not
/// running, or the computer slept.
const LATE: Duration = Duration::from_secs(30);

/// The wait after the first failed try; it doubles up to [`LONGEST_WAIT`].
const FIRST_WAIT: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_secs(600);

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn ms(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// Whether a call failed because the server was not reached.
fn offline(error: &Error) -> bool {
    matches!(error, Error::Http(_) | Error::Io(_))
}

impl Kastell {
    /// Keeps a message back for `undo_secs` seconds. [`Self::deliver_due`]
    /// sends it afterwards.
    pub(super) async fn hold(
        &self,
        account: &Account,
        mail: &dyn MailBackend,
        raw: Option<Vec<u8>>,
        draft: &Draft,
        undo_secs: u32,
    ) -> Result<SentMessage> {
        let drafts = self.mailbox_with_role(account, MailboxRole::Drafts).await?;
        let message = mail.hold(raw, draft, &drafts).await?;
        let copy = message.copy.clone();
        let send_at = now_ms() + ms(Duration::from_secs(undo_secs.into()));
        let entry = OutboxEntry {
            id: format!("{HELD}{}", uuid::Uuid::new_v4()),
            account: account.id,
            subject: draft.subject.clone(),
            message,
            send_at,
            attempts: 0,
        };
        self.write_large(|store| store.add_to_outbox(&entry))
            .map_err(|error| Error::NotSent { draft_id: copy.clone(), source: Box::new(error) })?;
        self.outbox_changed.notify_one();
        let send_at = jiff::Timestamp::from_millisecond(send_at).ok().map(|at| at.to_string());
        Ok(SentMessage { email_id: copy, submission_id: entry.id, send_at })
    }

    /// Takes a message back that Kastell holds; `None` if the server holds
    /// it.
    pub(super) fn take_back(&self, sent: &SentMessage) -> Option<Result<()>> {
        sent.submission_id.starts_with(HELD).then(|| match self.store().take_back(&sent.submission_id)? {
            true => Ok(()),
            false => Err(Error::AlreadySent),
        })
    }

    /// Waits until messages are due (or something about them changed), at
    /// most a minute, and returns those to send now with
    /// [`Self::deliver_held`].
    pub async fn wait_for_due(&self) -> Vec<OutboxEntry> {
        let next = self.store().next_in_outbox().ok().flatten();
        let wait = next.map_or(60_000, |at| (at - now_ms()).clamp(0, 60_000));
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(wait.unsigned_abs())) => {}
            () = self.outbox_changed.notified() => {}
        }
        match self.claim_due() {
            Ok(due) => due,
            Err(error) => {
                tracing::warn!(%error, "could not read the outbox");
                tokio::time::sleep(FIRST_WAIT).await;
                Vec::new()
            }
        }
    }

    fn claim_due(&self) -> Result<Vec<OutboxEntry>> {
        let (store, now) = (self.store(), now_ms());
        let mut claimed = Vec::new();
        for id in store.due_in_outbox(now)? {
            let mut delivering = self.delivering.lock().expect("delivering");
            if let Some(entry) = store.claim_in_outbox(&id, now)? {
                delivering.insert(id);
                claimed.push(entry);
            }
        }
        Ok(claimed)
    }

    /// Sends a message that [`Self::wait_for_due`] returned. Returns
    /// whether it was sent.
    pub async fn deliver_held(&self, entry: OutboxEntry) -> bool {
        let result = self.deliver(&entry).await;
        let settled = {
            let (store, id) = (self.store(), &entry.id);
            match &result {
                Ok(()) => store.remove_from_outbox(id),
                Err(DeliveryError::NotReached(error)) => {
                    let wait = FIRST_WAIT.saturating_mul(1 << entry.attempts.min(10)).min(LONGEST_WAIT);
                    tracing::warn!(%error, ?wait, "a message waits for its server");
                    store.retry_in_outbox(id, now_ms() + ms(wait), &error.to_string())
                }
                Err(DeliveryError::Refused(error)) => {
                    tracing::warn!(%error, "a message was not sent");
                    store.give_up_in_outbox(id, false, &error.to_string())
                }
                Err(DeliveryError::Unclear(error)) => {
                    tracing::warn!(%error, "the connection broke while sending a message");
                    store.give_up_in_outbox(id, true, &error.to_string())
                }
            }
        };
        if let Err(error) = settled {
            tracing::error!(%error, "could not note what became of a message");
        }
        self.delivering.lock().expect("delivering").remove(&entry.id);
        self.outbox_changed.notify_one();
        result.is_ok()
    }

    async fn deliver(&self, entry: &OutboxEntry) -> Result<(), DeliveryError> {
        // Until the message itself is handed over, nothing is sent.
        let before = |error: Error| match offline(&error) {
            true => DeliveryError::NotReached(error),
            false => DeliveryError::Refused(error),
        };
        let Some(account) = self.store().account(entry.account).map_err(before)? else { return Ok(()) };
        let mail = self.mail(&account).await.map_err(before)?;
        let sent = self.mailbox_with_role(&account, MailboxRole::Sent).await.map_err(before)?;
        if entry.attempts > 0 || now_ms() - entry.send_at > ms(LATE) {
            // Meanwhile the user may have opened the copy in drafts, here
            // or on another device, and sent, changed or deleted it.
            let copy = mail.emails_with_bodies(std::slice::from_ref(&entry.message.copy)).await.map_err(before)?;
            if copy.is_empty() {
                tracing::info!("a delayed message is no longer in drafts and is not sent");
                return Ok(());
            }
        }
        mail.deliver(&entry.message, &sent).await
    }

    /// Notes that a message is being sent, so that it is not forgotten if
    /// Kastell ends meanwhile: then [`Self::note_interrupted`] finds it.
    /// Returns the id of the note, for [`Self::sending_ended`].
    pub(super) fn note_sending(&self, account: AccountId, subject: &str) -> Result<String> {
        let id = format!("sending:{}", uuid::Uuid::new_v4());
        self.delivering.lock().expect("delivering").insert(id.clone());
        let noted = self.store().note_sending(&id, account, subject, now_ms());
        if noted.is_err() {
            self.delivering.lock().expect("delivering").remove(&id);
        }
        noted.map(|()| id)
    }

    /// Sending ended. `unseen` is the error the user has to hear about
    /// later, because nothing shows it now.
    pub(super) fn sending_ended(&self, note: &str, unseen: Option<&Error>) {
        let ended = match unseen {
            None => self.store().remove_from_outbox(note),
            Some(error) => self.store().give_up_in_outbox(note, false, &error.to_string()),
        };
        if let Err(error) = ended {
            // The note stays and is reported like an interrupted message.
            tracing::error!(%error, "could not note what became of a message");
        }
        self.delivering.lock().expect("delivering").remove(note);
    }

    /// Notes messages whose sending was cut off when Kastell ended. They
    /// are not sent again: that could send them twice. Returns whether
    /// there are any.
    pub fn note_interrupted(&self) -> Result<bool> {
        self.note_interrupted_before(now_ms() - ms(INTERRUPTED_AFTER))
    }

    /// [`Self::note_interrupted`] for sending that began before `before`.
    pub(super) fn note_interrupted_before(&self, before: i64) -> Result<bool> {
        let store = self.store();
        let interrupted = store.interrupted_in_outbox(before)?;
        let delivering = self.delivering.lock().expect("delivering");
        let mut found = false;
        for id in interrupted.iter().filter(|id| !delivering.contains(*id)) {
            store.give_up_in_outbox(id, true, "")?;
            found = true;
        }
        Ok(found)
    }

    /// The server of an account answers: tries its delayed messages again.
    pub fn retry_delayed(&self, account: AccountId) {
        match self.store().retry_delayed(account, now_ms()) {
            Ok(true) => self.outbox_changed.notify_one(),
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "could not read the outbox"),
        }
    }

    /// Messages that could not be sent as planned and that the user has not
    /// heard about yet.
    pub fn take_undelivered(&self) -> Result<Vec<Undelivered>> {
        self.store().take_undelivered()
    }

    /// Kastell is about to quit, and its windows with it: what fails from now
    /// on is noted for the next start. Call it before [`Self::finish_outbox`]
    /// and not in a task, which may begin too late.
    pub fn begin_quitting(&self) {
        self.quitting.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Kastell is about to quit: ends the undo time of every held message
    /// and waits until they and those on their way are sent, at most `limit`.
    /// What is left of the held ones is sent when Kastell runs again, and
    /// the user hears about the others then.
    pub async fn finish_outbox(&self, limit: Duration) {
        let finished = async {
            while self.outbox_busy() {
                // Each time: a message may only be getting into the outbox.
                if let Err(error) = self.store().end_undo_time(now_ms()) {
                    tracing::warn!(%error, "could not read the outbox");
                    return;
                }
                self.outbox_changed.notify_one();
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        if tokio::time::timeout(limit, finished).await.is_err() {
            tracing::warn!("quitting before every message was sent");
        }
    }

    /// Whether messages still have to be sent before Kastell quits. Those
    /// whose server cannot be reached wait for the next start.
    pub fn outbox_busy(&self) -> bool {
        // In this order: a message on its way may get into the outbox, and
        // from there to those being delivered.
        self.sending.is_busy()
            || self.store().waits_for_undo_time().unwrap_or(false)
            || !self.delivering.lock().expect("delivering").is_empty()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use serde_json::{Value, json};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    use super::*;
    use crate::backend::HeldMessage;
    use crate::model::Address;
    use crate::secrets::MemoryStore;
    use crate::store::SendProblem;
    use crate::sync::SyncEngine;

    /// A stand-in for Microsoft Graph that takes messages and answers
    /// `sendMail` with `status`. The copy in drafts exists if `copy`.
    async fn server(status: u16, copy: bool) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1.0/me/messages"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "copy-1"})))
            .mount(&server)
            .await;
        let refusal = json!({"error": {"code": "ErrorQuota", "message": "not today"}});
        Mock::given(method("POST"))
            .and(path("/v1.0/me/sendMail"))
            .respond_with(ResponseTemplate::new(status).set_body_json(refusal))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/messages/copy-1/$value"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes("Subject: Hallo\r\n\r\nText"))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/v1.0/me/messages/copy-1"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1.0/$batch"))
            .respond_with(move |request: &Request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let requests = body["requests"].as_array().unwrap();
                let responses: Vec<Value> = requests
                    .iter()
                    .map(|r| match copy {
                        true => json!({"id": r["id"], "status": 200, "body": {
                            "id": "copy-1", "conversationId": "c", "parentFolderId": "drafts",
                            "receivedDateTime": "2026-12-01T10:00:00Z", "subject": "Hallo"
                        }}),
                        false => {
                            json!({"id": r["id"], "status": 404, "body": {"error": {"code": "ErrorItemNotFound"}}})
                        }
                    })
                    .collect();
                ResponseTemplate::new(200).set_body_json(json!({"responses": responses}))
            })
            .mount(&server)
            .await;
        server
    }

    pub(in crate::service) fn account(api: &str) -> Account {
        let api = Url::parse(&format!("{api}/v1.0/")).unwrap();
        Account::new(
            EmailAddress::parse("ada@outlook.com").unwrap(),
            Server::Graph { api },
            AuthMethod::OAuth {
                client_id: "app-1".into(),
                token_endpoint: Url::parse("https://login.test/token").unwrap(),
                revocation_endpoint: None,
                client_secret: None,
            },
        )
    }

    /// Kastell with one Microsoft account, on the database `store`.
    pub(in crate::service) fn kastell(store: Store, account: &Account) -> Arc<Kastell> {
        store.save_account(account).unwrap();
        let folder = |id: &str, role: &str| -> Mailbox {
            serde_json::from_value(json!({"id": id, "name": id, "role": role})).unwrap()
        };
        store.replace_mailboxes(account.id, &[folder("drafts", "drafts"), folder("sent", "sent")]).unwrap();
        let secrets = Arc::new(MemoryStore::default());
        let tokens = Tokens { access_token: "at-1".into(), refresh_token: None, expires_at: None };
        secrets.set(account.id, SecretKind::OAuthTokens, &serde_json::to_string(&tokens).unwrap()).unwrap();
        Arc::new(Kastell::new(reqwest::Client::new(), store, secrets))
    }

    pub(in crate::service) fn draft() -> Draft {
        let person = |email: &str| Address { name: None, email: email.into() };
        Draft {
            from: Some(person("ada@outlook.com")),
            to: vec![person("bea@example.org")],
            subject: "Hallo".into(),
            body: "Text".into(),
            ..Draft::default()
        }
    }

    fn engine(kastell: &Arc<Kastell>) -> Arc<SyncEngine> {
        SyncEngine::new(kastell.clone(), tokio::runtime::Handle::current())
    }

    async fn sends(server: &MockServer) -> usize {
        let requests = server.received_requests().await.unwrap();
        requests.iter().filter(|r| r.url.path() == "/v1.0/me/sendMail").count()
    }

    async fn until(what: &str, done: impl AsyncFn() -> bool) {
        for _ in 0..200 {
            if done().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{what} did not happen");
    }

    /// A message in the outbox that was held `ago` seconds ago.
    fn entry(account: &Account, ago: i64) -> OutboxEntry {
        OutboxEntry {
            id: format!("{HELD}{}", uuid::Uuid::new_v4()),
            account: account.id,
            subject: "Hallo".into(),
            message: HeldMessage { copy: "copy-1".into(), envelope: String::new(), raw: Some(b"To: b@c.de".to_vec()) },
            send_at: now_ms() - ago * 1000,
            attempts: 0,
        }
    }

    #[tokio::test]
    async fn sends_when_the_undo_time_is_over() {
        let server = server(202, true).await;
        let account = account(&server.uri());
        let kastell = kastell(Store::open_in_memory().unwrap(), &account);
        let _engine = engine(&kastell);
        let sent = kastell.send(&account, &draft(), 1).await.unwrap();
        assert_eq!(sent.email_id, "copy-1", "the copy waits in drafts");
        assert!(sent.send_at.is_some());
        assert_eq!(sends(&server).await, 0, "not before the time is over");
        until("sending", async || sends(&server).await == 1 && !kastell.outbox_busy()).await;
        assert!(matches!(kastell.cancel_send(&account, &sent).await, Err(Error::AlreadySent)));
        assert!(kastell.take_undelivered().unwrap().is_empty());
        let requests = server.received_requests().await.unwrap();
        assert!(requests.iter().any(|r| r.method.as_str() == "DELETE"), "the copy in drafts goes");
    }

    #[tokio::test]
    async fn a_message_can_be_taken_back_once() {
        let server = server(202, true).await;
        let account = account(&server.uri());
        let kastell = kastell(Store::open_in_memory().unwrap(), &account);
        let _engine = engine(&kastell);
        let sent = kastell.send(&account, &draft(), 30).await.unwrap();
        kastell.cancel_send(&account, &sent).await.unwrap();
        assert!(kastell.cancel_send(&account, &sent).await.is_err(), "only once");
        kastell.finish_outbox(Duration::from_secs(5)).await;
        assert_eq!(sends(&server).await, 0);
    }

    #[tokio::test]
    async fn quitting_sends_held_messages_at_once() {
        let server = server(202, true).await;
        let account = account(&server.uri());
        let kastell = kastell(Store::open_in_memory().unwrap(), &account);
        let _engine = engine(&kastell);
        kastell.send(&account, &draft(), 30).await.unwrap();
        assert!(kastell.outbox_busy());
        kastell.finish_outbox(Duration::from_secs(5)).await;
        assert!(!kastell.outbox_busy());
        assert_eq!(sends(&server).await, 1);
    }

    #[tokio::test]
    async fn a_message_from_the_last_run_is_sent_unless_its_copy_is_gone() {
        for (copy, expected) in [(true, 1), (false, 0)] {
            let server = server(202, copy).await;
            let account = account(&server.uri());
            let kastell = kastell(Store::open_in_memory().unwrap(), &account);
            kastell.store().add_to_outbox(&entry(&account, 3600)).unwrap();
            let _engine = engine(&kastell);
            until("emptying the outbox", async || !kastell.outbox_busy()).await;
            assert_eq!(sends(&server).await, expected);
            assert!(kastell.take_undelivered().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn the_user_hears_once_about_a_refused_message() {
        let server = server(400, true).await;
        let account = account(&server.uri());
        let kastell = kastell(Store::open_in_memory().unwrap(), &account);
        let engine = engine(&kastell);
        let mut events = engine.subscribe();
        kastell.send(&account, &draft(), 1).await.unwrap();
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.unwrap().unwrap();
        assert!(matches!(event, crate::sync::SyncEvent::Undelivered { account: id } if id == account.id), "{event:?}");
        let undelivered = kastell.take_undelivered().unwrap();
        assert_eq!(undelivered.len(), 1);
        assert_eq!((undelivered[0].subject.as_str(), undelivered[0].problem), ("Hallo", SendProblem::Failed));
        assert!(undelivered[0].details.contains("not today"), "{}", undelivered[0].details);
        assert!(kastell.take_undelivered().unwrap().is_empty());
        assert_eq!(sends(&server).await, 1, "it is not tried again");
    }

    #[tokio::test]
    async fn without_a_connection_the_message_waits() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("kastell.db");
        // Nothing listens here.
        let mut account = account("http://127.0.0.1:1");
        {
            let kastell = kastell(Store::open(&file).unwrap(), &account);
            kastell.store().add_to_outbox(&entry(&account, 0)).unwrap();
            let engine = engine(&kastell);
            let mut events = engine.subscribe();
            tokio::time::timeout(Duration::from_secs(10), events.recv()).await.unwrap().unwrap();
            let undelivered = kastell.take_undelivered().unwrap();
            assert_eq!(undelivered[0].problem, SendProblem::Delayed);
            assert!(kastell.take_undelivered().unwrap().is_empty(), "said once");
            assert!(!kastell.outbox_busy(), "quitting does not wait for the connection");
        }
        // The next start, with a connection.
        let server = server(202, true).await;
        account.server = Server::Graph { api: Url::parse(&format!("{}/v1.0/", server.uri())).unwrap() };
        let kastell = kastell(Store::open(&file).unwrap(), &account);
        let _engine = engine(&kastell);
        kastell.retry_delayed(account.id);
        until("sending", async || sends(&server).await == 1).await;
        until("emptying the outbox", async || !kastell.outbox_busy()).await;
        assert_eq!(kastell.store().next_in_outbox().unwrap(), None);
    }

    #[tokio::test]
    async fn an_interrupted_message_is_not_sent_twice() {
        let server = server(202, true).await;
        let account = account(&server.uri());
        let kastell = kastell(Store::open_in_memory().unwrap(), &account);
        let entry = entry(&account, 600);
        kastell.store().add_to_outbox(&entry).unwrap();
        kastell.store().claim_in_outbox(&entry.id, now_ms() - 600_000).unwrap().unwrap();
        assert!(kastell.note_interrupted().unwrap());
        let undelivered = kastell.take_undelivered().unwrap();
        assert_eq!(undelivered[0].problem, SendProblem::Unclear);
        let _engine = engine(&kastell);
        kastell.finish_outbox(Duration::from_secs(5)).await;
        assert_eq!(sends(&server).await, 0);
    }
    /// Whether the copy in drafts is still there cannot be told after the
    /// folder was created again. The user has to hear that, instead of the
    /// message being dropped as one they deleted.
    #[tokio::test]
    async fn a_delayed_message_is_not_dropped_when_drafts_was_recreated() {
        use crate::backend::imap::test_server::{Folder, TestServer};
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("Drafts", |drafts| drafts.add("Rechnung", None, &[]));
        let (kastell, account) = crate::service::mail::tests::imap_kastell(&server).await;
        let copy = kastell.sync_listing(&account, "Drafts", 1).await.unwrap()[0].email.id.clone();
        let entry = OutboxEntry {
            id: "held:1".into(),
            account: account.id,
            subject: "Rechnung".into(),
            message: HeldMessage { copy, envelope: "{}".into(), raw: Some(vec![]) },
            send_at: 0,
            attempts: 1,
        };
        server.change("Drafts", |drafts| *drafts = Folder::new(2));
        let result = kastell.deliver(&entry).await;
        assert!(matches!(result, Err(DeliveryError::Refused(Error::FolderRecreated(_)))), "{result:?}");
    }
}
