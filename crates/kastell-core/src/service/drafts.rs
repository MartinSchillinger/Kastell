//! Drafts while they are written. Their text is first saved on this device
//! and then on the server, so that nothing is lost when the server cannot
//! be reached, the pane is left or Kastell ends. As soon as the server has
//! the latest text, the copy on this device goes.
//!
//! A compose pane chooses a key for its draft and uses it for every call.

use std::time::Duration;

use super::*;
use crate::store::LocalDraft;

/// A draft that only this device has in its latest version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptDraft {
    pub key: String,
    pub account: AccountId,
    pub draft: Draft,
}

/// What Kastell knows about a draft beside its text, until it ends.
#[derive(Default)]
pub(super) struct OpenDraft {
    /// Held while the draft goes to the server: one save after the other,
    /// each replacing the copy of the one before.
    saving: tokio::sync::Mutex<()>,
    state: Mutex<DraftState>,
}

#[derive(Default)]
struct DraftState {
    /// The latest copy on the server.
    saved_as: Option<String>,
    /// The number of the latest text, as the pane counts.
    version: u64,
    /// A pane shows the draft.
    open: bool,
    /// How many saves on the server are under way or wait for their turn.
    saves: usize,
    /// It was sent or discarded.
    gone: bool,
}

impl DraftState {
    /// No pane shows the draft, and it is not on its way to the server.
    fn is_left(&self) -> bool {
        !self.open && self.saves == 0
    }
}

/// A save on the server, until it ends.
struct Saving(Arc<OpenDraft>);

impl Saving {
    fn begin(slot: Arc<OpenDraft>) -> Self {
        slot.state().saves += 1;
        Self(slot)
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        self.0.state().saves -= 1;
    }
}

impl OpenDraft {
    fn state(&self) -> MutexGuard<'_, DraftState> {
        self.state.lock().expect("draft state")
    }
}

impl Kastell {
    fn open_draft(&self, key: &str) -> Arc<OpenDraft> {
        self.drafts.lock().expect("drafts").entry(key.to_owned()).or_default().clone()
    }

    /// A pane begins to write a draft under a new key.
    pub fn begin_draft(&self, key: &str) {
        self.open_draft(key).state().open = true;
    }

    /// Saves a draft on this device. `version` counts the changes in the
    /// pane: an older text never replaces a newer one, whichever comes
    /// first.
    pub fn keep_draft(&self, account: &Account, key: &str, version: u64, draft: &Draft) -> Result<()> {
        let slot = self.open_draft(key);
        let mut state = slot.state();
        if state.gone || version < state.version {
            return Ok(());
        }
        state.version = version;
        let mut draft = draft.clone();
        if state.saved_as.is_some() {
            draft.saved_as = state.saved_as.clone();
        }
        self.files.share(account.id, &mut draft);
        let store = self.store();
        let saved = store.local_draft_file_ids(key)?;
        let files: Vec<_> = draft.attachments.iter().filter(|a| !saved.contains(&a.blob_id)).collect();
        store.save_local_draft(key, account.id, &draft, &files)
    }

    /// The pane of a draft is gone: from now on Kastell sees to it that the
    /// draft gets to the server.
    pub fn leave_draft(&self, key: &str) {
        self.open_draft(key).state().open = false;
    }

    /// Saves a draft kept with [`Self::keep_draft`] on the server. Returns
    /// the id of its copy there, or `None` if it was sent or discarded.
    pub fn upload_draft(
        self: &Arc<Self>,
        account: &Account,
        key: &str,
    ) -> impl Future<Output = Result<Option<String>>> + Send + 'static {
        // Counts from now on, not from when the work begins.
        let busy = (self.saving_drafts.begin(), Saving::begin(self.open_draft(key)));
        let (core, account, key) = (self.clone(), account.clone(), key.to_owned());
        async move {
            let _busy = busy;
            core.save_kept(&account, &key).await
        }
    }

    async fn save_kept(&self, account: &Account, key: &str) -> Result<Option<String>> {
        let slot = self.open_draft(key);
        let _saving = slot.saving.lock().await;
        if slot.state().gone {
            return Ok(None);
        }
        let Some(LocalDraft { mut draft, revision, .. }) = self.store().local_draft(key)? else {
            // The save before had the same text.
            return Ok(slot.state().saved_as.clone());
        };
        if let Some(saved_as) = slot.state().saved_as.clone() {
            draft.saved_as = Some(saved_as);
        }
        self.restore_files(key, account.id, &mut draft)?;
        let id = self.save_draft(account, &draft).await?;
        let gone = {
            let mut state = slot.state();
            state.saved_as = Some(id.clone());
            state.gone
        };
        if gone {
            // Discarded meanwhile: `discard_kept` waits for this save and
            // deletes the copy.
            return Ok(None);
        }
        self.store().local_draft_uploaded(key, revision, &id)?;
        Ok(Some(id))
    }

    /// Gives a draft from the database its attachments back: from other
    /// copies of it, or else as they were saved with it.
    fn restore_files(&self, key: &str, account: AccountId, draft: &mut Draft) -> Result<()> {
        self.files.share(account, draft);
        for attachment in draft.attachments.iter().filter(|a| a.file.content().is_none()) {
            if let Some(data) = self.store().local_draft_file(key, &attachment.blob_id)? {
                attachment.file.fill(data);
            }
        }
        Ok(())
    }

    /// Sends a draft like [`Self::send`]. Until that worked, it stays on
    /// this device.
    pub fn send_draft(
        self: &Arc<Self>,
        account: &Account,
        key: &str,
        version: u64,
        draft: &Draft,
        undo_secs: u32,
    ) -> impl Future<Output = Result<SentMessage>> + Send + use<> {
        // Counts from now on, so that quitting right away waits for it.
        let busy = self.outbox.begin_sending();
        let (core, account, key, draft) = (self.clone(), account.clone(), key.to_owned(), draft.clone());
        async move {
            let _busy = busy;
            core.send_kept(&account, &key, version, draft, undo_secs).await
        }
    }

    async fn send_kept(
        &self,
        account: &Account,
        key: &str,
        version: u64,
        mut draft: Draft,
        undo_secs: u32,
    ) -> Result<SentMessage> {
        self.keep_draft(account, key, version, &draft)?;
        // If Kastell ends before this does, the user hears of it at the next
        // start.
        let note = self.outbox.note_sending(account.id, &draft.subject)?;
        let slot = self.open_draft(key);
        // A save that is under way replaces the copy the message replaces.
        let _saving = slot.saving.lock().await;
        if let Some(saved_as) = slot.state().saved_as.clone() {
            draft.saved_as = Some(saved_as);
        }
        self.files.share(account.id, &mut draft);
        let result = self.send(account, &draft, undo_secs).await;
        match &result {
            Ok(_) => {
                slot.state().gone = true;
                self.outbox.sending_ended(&note, None);
                if let Err(error) = self.store().delete_local_draft(key) {
                    // The message is sent, which is what the user has to
                    // know. `kept_drafts` tries this again.
                    tracing::warn!(%error, "a sent draft is still on this device");
                }
            }
            Err(error) => {
                let open = {
                    let mut state = slot.state();
                    if let Error::NotSent { draft_id, .. } = error {
                        state.saved_as = Some(draft_id.clone());
                    }
                    state.open
                };
                // Without a pane nobody sees the error, nor in one that goes
                // with Kastell.
                let unseen = !open || self.quitting.load(std::sync::atomic::Ordering::SeqCst);
                self.outbox.sending_ended(&note, unseen.then_some(error));
            }
        }
        result
    }

    /// Deletes a draft here and on the server. `saved_as` is its copy
    /// there, if the pane knows one.
    pub fn discard_kept(
        self: &Arc<Self>,
        account: &Account,
        key: &str,
        saved_as: Option<String>,
    ) -> impl Future<Output = Result<()>> + Send + 'static {
        // Counts from now on, so that quitting right away waits for it.
        let busy = self.saving_drafts.begin();
        let (core, account, key) = (self.clone(), account.clone(), key.to_owned());
        async move {
            let _busy = busy;
            let slot = core.open_draft(&key);
            slot.state().gone = true;
            core.store().delete_local_draft(&key)?;
            // A save under way makes one more copy, which goes too.
            let _saving = slot.saving.lock().await;
            let copy = slot.state().saved_as.clone().or(saved_as);
            match copy {
                Some(id) => core.discard_draft(&account, &id).await,
                None => Ok(()),
            }
        }
    }

    /// The drafts only this device has, without those a pane shows or that
    /// are on their way to the server.
    pub fn kept_drafts(&self) -> Result<Vec<KeptDraft>> {
        let kept = self.reads().local_drafts()?;
        let slot = |key: &str| self.drafts.lock().expect("drafts").get(key).cloned();
        let (gone, kept): (Vec<_>, Vec<_>) =
            kept.into_iter().partition(|kept| slot(&kept.id).is_some_and(|slot| slot.state().gone));
        for sent in gone {
            // It was sent or discarded, but could not be deleted then.
            self.store().delete_local_draft(&sent.id)?;
        }
        Ok(kept
            .into_iter()
            .filter(|kept| slot(&kept.id).is_none_or(|slot| slot.state().is_left()))
            .map(|kept| KeptDraft { key: kept.id, account: kept.account, draft: kept.draft })
            .collect())
    }

    /// Opens a kept draft again in a pane, which goes on with its key.
    /// Returns the draft as it is now; `None` if it is on the server by now.
    pub fn reopen_draft(&self, key: &str) -> Result<Option<Draft>> {
        let Some(mut kept) = self.store().local_draft(key)? else { return Ok(None) };
        self.restore_files(key, kept.account, &mut kept.draft)?;
        let slot = self.open_draft(key);
        let mut state = slot.state();
        state.open = true;
        state.version = 0;
        Ok(Some(kept.draft))
    }

    /// Saves the kept drafts of an account on its server, which answers
    /// again.
    pub(crate) async fn upload_kept_drafts(self: &Arc<Self>, account: &Account) {
        let kept = self.kept_drafts().unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read the drafts on this device");
            Vec::new()
        });
        for draft in kept.into_iter().filter(|kept| kept.account == account.id) {
            match self.upload_draft(account, &draft.key).await {
                Ok(_) => tracing::info!("a draft from this device is on the server now"),
                Err(error) => tracing::warn!(%error, "could not save a draft from this device"),
            }
        }
    }

    /// Whether drafts are on their way to the server.
    pub fn drafts_busy(&self) -> bool {
        self.saving_drafts.is_busy()
    }

    /// Kastell is about to quit: waits for drafts on their way to the
    /// server, at most `limit`. They are on this device in any case.
    pub async fn finish_drafts(&self, limit: Duration) {
        let finished = async {
            while self.drafts_busy() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(limit, finished).await.ok();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    use super::super::outbox::tests::{account, draft, kastell};
    use super::*;
    use crate::store::SendProblem;

    /// A stand-in for the messages of Microsoft Graph, by id.
    #[derive(Clone, Default)]
    struct Messages {
        stored: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
        created: Arc<std::sync::atomic::AtomicUsize>,
        /// Every request fails like this while set.
        failure: Arc<Mutex<Option<u16>>>,
        /// How long saving and sending take.
        slow: Option<Duration>,
    }

    impl Messages {
        fn slow() -> Self {
            Self { slow: Some(Duration::from_millis(150)), ..Self::default() }
        }

        /// The only message on the server.
        fn only(&self) -> String {
            let stored = self.stored.lock().unwrap();
            assert_eq!(stored.len(), 1, "one copy, not {:?}", stored.keys());
            String::from_utf8_lossy(stored.values().next().unwrap()).into_owned()
        }

        fn is_empty(&self) -> bool {
            self.stored.lock().unwrap().is_empty()
        }

        fn fail(&self, status: Option<u16>) {
            *self.failure.lock().unwrap() = status;
        }
    }

    impl Respond for Messages {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            use base64::Engine;
            let error = |status: u16, code: &str| {
                ResponseTemplate::new(status).set_body_json(json!({"error": {"code": code, "message": "no"}}))
            };
            if let Some(status) = *self.failure.lock().unwrap() {
                return error(status, "ErrorAccessDenied");
            }
            let path = request.url.path().trim_start_matches("/v1.0/").trim_start_matches("me/").to_owned();
            let id = path.trim_start_matches("messages/").trim_end_matches("/$value").to_owned();
            let mut stored = self.stored.lock().unwrap();
            match (request.method.as_str(), path.as_str()) {
                ("POST", "messages") => {
                    let raw = base64::engine::general_purpose::STANDARD.decode(&request.body).unwrap();
                    let count = self.created.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    stored.insert(format!("m{count}"), raw);
                    let answer = ResponseTemplate::new(201).set_body_json(json!({"id": format!("m{count}")}));
                    answer.set_delay(self.slow.unwrap_or_default())
                }
                // Only deletions come in batches here.
                ("POST", "$batch") => {
                    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
                    let requests = body["requests"].as_array().unwrap();
                    let answer = |r: &serde_json::Value| {
                        assert_eq!(r["method"], "DELETE");
                        let id = r["url"].as_str().unwrap().rsplit('/').next().unwrap();
                        json!({"id": r["id"], "status": if stored.remove(id).is_some() { 204 } else { 404 }})
                    };
                    let responses: Vec<_> = requests.iter().map(answer).collect();
                    ResponseTemplate::new(200).set_body_json(json!({"responses": responses}))
                }
                ("POST", "sendMail") => ResponseTemplate::new(202).set_delay(self.slow.unwrap_or_default()),
                ("DELETE", _) if stored.remove(&id).is_some() => ResponseTemplate::new(204),
                ("GET", _) if stored.contains_key(&id) => {
                    ResponseTemplate::new(200).set_body_bytes(stored[&id].clone())
                }
                _ => error(404, "ErrorItemNotFound"),
            }
        }
    }

    async fn setup(messages: &Messages) -> (MockServer, Arc<Kastell>, Account) {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(messages.clone()).mount(&server).await;
        let account = account(&server.uri());
        let kastell = kastell(Store::open_in_memory().unwrap(), &account);
        (server, kastell, account)
    }

    fn text(body: &str) -> Draft {
        Draft { body: body.into(), ..draft() }
    }

    fn attachment() -> Attachment {
        Attachment::from_data(b"a;b".to_vec(), "a.csv", "text/csv")
    }

    /// Starts a save and waits until the server works on it.
    async fn start_save(kastell: &Arc<Kastell>, account: &Account) -> tokio::task::JoinHandle<Result<Option<String>>> {
        let saving = tokio::spawn(kastell.upload_draft(account, "a"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        saving
    }

    #[tokio::test]
    async fn a_draft_stays_on_this_device_until_the_server_has_it() {
        let messages = Messages::default();
        let (_server, kastell, account) = setup(&messages).await;
        messages.fail(Some(403));
        kastell.begin_draft("a");
        kastell.keep_draft(&account, "a", 1, &text("Erster Satz")).unwrap();
        assert!(kastell.upload_draft(&account, "a").await.is_err());
        assert!(kastell.kept_drafts().unwrap().is_empty(), "the pane still has it");
        kastell.leave_draft("a");
        let kept = kastell.kept_drafts().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].draft.body, "Erster Satz");

        messages.fail(None);
        kastell.upload_kept_drafts(&account).await;
        assert!(kastell.kept_drafts().unwrap().is_empty());
        assert!(messages.only().contains("Erster Satz"));
        assert!(!kastell.drafts_busy());
    }

    #[tokio::test]
    async fn the_newest_text_wins_and_leaves_one_copy() {
        let messages = Messages::slow();
        let (_server, kastell, account) = setup(&messages).await;
        kastell.keep_draft(&account, "a", 1, &text("Eins")).unwrap();
        let first = start_save(&kastell, &account).await;
        // The pane is left while the first save is under way.
        kastell.keep_draft(&account, "a", 3, &text("Drei")).unwrap();
        kastell.keep_draft(&account, "a", 2, &text("Zwei")).unwrap();
        let second = kastell.upload_draft(&account, "a");
        assert!(kastell.drafts_busy());
        assert!(kastell.kept_drafts().unwrap().is_empty(), "it is on its way");
        let (first, second) = (first.await.unwrap().unwrap(), second.await.unwrap());
        assert_ne!(first, second);
        assert!(messages.only().contains("Drei"));
        assert!(kastell.store().local_drafts().unwrap().is_empty());
    }

    #[tokio::test]
    async fn sending_replaces_the_copy_of_a_running_save() {
        let messages = Messages::slow();
        let (_server, kastell, account) = setup(&messages).await;
        kastell.keep_draft(&account, "a", 1, &text("Eins")).unwrap();
        let saving = start_save(&kastell, &account).await;
        kastell.send_draft(&account, "a", 2, &text("Eins und zwei"), 0).await.unwrap();
        saving.await.unwrap().unwrap();
        assert!(messages.is_empty(), "no draft is left behind");
        // What comes too late changes nothing.
        kastell.keep_draft(&account, "a", 3, &text("Nachzügler")).unwrap();
        assert_eq!(kastell.upload_draft(&account, "a").await.unwrap(), None);
        assert!(kastell.store().local_drafts().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_send_keeps_the_draft() {
        let messages = Messages::default();
        let (_server, kastell, account) = setup(&messages).await;
        messages.fail(Some(403));
        kastell.begin_draft("a");
        assert!(kastell.send_draft(&account, "a", 1, &text("Wichtig"), 0).await.is_err());
        assert_eq!(kastell.store().local_drafts().unwrap()[0].draft.body, "Wichtig");
        assert!(kastell.outbox().take_undelivered().unwrap().is_empty(), "the pane shows the error");
        kastell.leave_draft("a");
        assert!(kastell.send_draft(&account, "a", 1, &text("Wichtig"), 0).await.is_err());
        assert_eq!(kastell.outbox().take_undelivered().unwrap().len(), 1, "no pane is there to show it");
    }

    #[tokio::test]
    async fn discarding_wins_over_a_running_save() {
        let messages = Messages::slow();
        let (_server, kastell, account) = setup(&messages).await;
        kastell.keep_draft(&account, "a", 1, &text("Eins")).unwrap();
        let saving = start_save(&kastell, &account).await;
        kastell.discard_kept(&account, "a", None).await.unwrap();
        assert_eq!(saving.await.unwrap().unwrap(), None);
        assert!(messages.is_empty());
        assert!(kastell.kept_drafts().unwrap().is_empty());
    }

    /// Whoever quits right after discarding has to wait for it, or the draft
    /// is back at the next start.
    #[tokio::test]
    async fn discarding_counts_before_its_work_begins() {
        let messages = Messages::default();
        let (_server, kastell, account) = setup(&messages).await;
        kastell.keep_draft(&account, "a", 1, &text("Eins")).unwrap();
        kastell.upload_draft(&account, "a").await.unwrap();
        kastell.keep_draft(&account, "a", 2, &text("Zwei")).unwrap();
        assert!(!kastell.drafts_busy());
        let discarding = kastell.discard_kept(&account, "a", None);
        assert!(kastell.drafts_busy(), "nothing has run yet, but quitting waits");
        discarding.await.unwrap();
        assert!(!kastell.drafts_busy());
        assert!(messages.is_empty());
        assert!(kastell.store().local_drafts().unwrap().is_empty());
    }

    async fn sent(server: &MockServer) -> usize {
        let requests = server.received_requests().await.unwrap();
        requests.iter().filter(|r| r.url.path() == "/v1.0/me/sendMail").count()
    }

    #[tokio::test]
    async fn quitting_waits_for_a_message_on_its_way() {
        // Sent at once, and held back for "Undo send" by Kastell.
        for undo_secs in [0, 30] {
            let messages = Messages::slow();
            let (server, kastell, account) = setup(&messages).await;
            let _engine = crate::sync::SyncEngine::new(kastell.clone(), tokio::runtime::Handle::current());
            kastell.begin_draft("a");
            let text = text("Wichtig");
            let sending = kastell.send_draft(&account, "a", 1, &text, undo_secs);
            let quitting = async {
                // The server works on it by now.
                tokio::time::sleep(Duration::from_millis(50)).await;
                kastell.outbox().finish(Duration::from_secs(5)).await;
                assert_eq!(sent(&server).await, 1, "undo time {undo_secs}");
            };
            let (result, ()) = tokio::join!(sending, quitting);
            result.unwrap();
            assert!(!kastell.outbox().is_busy());
            assert!(kastell.store().local_drafts().unwrap().is_empty());
            assert!(kastell.outbox().take_undelivered().unwrap().is_empty(), "all went well");
        }
    }

    /// Whoever quits right after "Send" must not lose the message.
    #[tokio::test]
    async fn sending_counts_before_its_work_begins() {
        let (_server, kastell, account) = setup(&Messages::default()).await;
        let text = text("Wichtig");
        let sending = kastell.send_draft(&account, "a", 1, &text, 0);
        assert!(kastell.outbox().is_busy(), "nothing has run yet, but quitting waits");
        sending.await.unwrap();
        assert!(!kastell.outbox().is_busy());
    }

    /// The pane that would show the error goes with Kastell, so the user
    /// hears of it at the next start.
    #[tokio::test]
    async fn a_send_that_fails_while_quitting_is_reported() {
        let messages = Messages::default();
        messages.fail(Some(403));
        let (_server, kastell, online) = setup(&messages).await;
        // Nothing listens here.
        let offline = super::super::outbox::tests::account("http://127.0.0.1:1");
        kastell.store().save_account(&offline).unwrap();
        kastell.begin_quitting();
        for account in [online, offline] {
            let key = account.id.to_string();
            kastell.begin_draft(&key);
            let text = text("Wichtig");
            let sending = kastell.send_draft(&account, &key, 1, &text, 0);
            let (result, ()) = tokio::join!(sending, kastell.outbox().finish(Duration::from_secs(5)));
            assert!(result.is_err());
            assert!(!kastell.outbox().is_busy());
            let undelivered = kastell.outbox().take_undelivered().unwrap();
            assert_eq!(undelivered.len(), 1);
            assert_eq!((undelivered[0].account, undelivered[0].problem), (account.id, SendProblem::Failed));
            assert!(!undelivered[0].details.is_empty());
            assert_eq!(kastell.store().local_draft(&key).unwrap().unwrap().draft.body, "Wichtig");
        }
    }

    /// Quitting does not wait forever for a server that stops answering. The
    /// text is still here at the next start, and the user hears that nobody
    /// knows whether the message was sent.
    #[tokio::test]
    async fn quitting_gives_up_on_a_server_that_stops_answering() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("kastell.db");
        let messages = Messages { slow: Some(Duration::from_secs(60)), ..Messages::default() };
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(messages).mount(&server).await;
        let account = account(&server.uri());
        {
            let kastell = kastell(Store::open(&file).unwrap(), &account);
            kastell.begin_draft("a");
            let text = text("Wichtig");
            tokio::select! {
                _ = kastell.send_draft(&account, "a", 1, &text, 0) => panic!("the server does not answer"),
                () = async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let start = std::time::Instant::now();
                    kastell.outbox().finish(Duration::from_millis(300)).await;
                    assert!(start.elapsed() >= Duration::from_millis(300), "it waits");
                    assert!(start.elapsed() < Duration::from_secs(5), "but not for long");
                } => {}
            }
        }
        // The next start.
        let kastell = kastell(Store::open(&file).unwrap(), &account);
        assert_eq!(kastell.kept_drafts().unwrap()[0].draft.body, "Wichtig");
        let later = jiff::Timestamp::now().as_millisecond() + 600_000;
        assert!(kastell.outbox().note_interrupted_before(later).unwrap());
        assert_eq!(kastell.outbox().take_undelivered().unwrap()[0].problem, SendProblem::Unclear);
    }

    /// The attachments of a draft that is opened again are parts of its copy
    /// on the server, which every save replaces.
    #[tokio::test]
    async fn attachments_survive_saving_again_and_again() {
        let messages = Messages::default();
        let (_server, kastell, account) = setup(&messages).await;
        let new = Draft { attachments: vec![attachment()], ..text("Eins") };
        kastell.keep_draft(&account, "a", 1, &new).unwrap();
        let id = kastell.upload_draft(&account, "a").await.unwrap().unwrap();
        drop(new);
        // Opened again later: the file is a part of the saved message now.
        let file = Attachment::new(csv_in(&messages, &id), "a.csv", "text/csv", 3);
        let opened = Draft { attachments: vec![file], saved_as: Some(id), ..text("Zwei") };
        for version in 1..4 {
            kastell.keep_draft(&account, "b", version, &opened).unwrap();
            kastell.upload_draft(&account, "b").await.unwrap();
            assert!(messages.only().contains("a.csv"));
        }
    }

    /// What the account's key makes of the only message on the server.
    fn opened(kastell: &Kastell, account: &Account, raw: &str) -> Opened {
        let open = |keyring: &Keyring<'_>| {
            let keys = keyring.secret_keys(account.id)?;
            let pgp: Vec<_> = keys.iter().map(UnlockedKey::as_pair).collect();
            pgp_mime::open(raw.as_bytes(), &pgp, &[])
        };
        kastell.keyring(open).unwrap().expect("a protected message")
    }

    #[tokio::test]
    async fn the_server_gets_drafts_of_encrypted_mail_encrypted() {
        let messages = Messages::default();
        let (_server, kastell, account) = setup(&messages).await;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("zahlen.csv");
        std::fs::write(&path, "geheim;1").unwrap();
        let file = kastell.attach_file_here(&path).await.unwrap();
        let bcc = vec![Address { name: None, email: "chef@example.org".into() }];
        let plain = Draft { attachments: vec![file], bcc, subject: "Vorhaben".into(), ..text("Streng geheim") };
        kastell.keep_draft(&account, "a", 1, &plain).unwrap();
        kastell.upload_draft(&account, "a").await.unwrap();
        assert!(messages.only().contains("Streng geheim"));

        // Without a key the draft stays here, and the server's copy as it was.
        let secret = Draft { encrypt: true, body: "Noch geheimer".into(), ..plain };
        kastell.keep_draft(&account, "a", 2, &secret).unwrap();
        assert!(matches!(kastell.upload_draft(&account, "a").await, Err(Error::Crypto(_))));
        assert_eq!(kastell.store().local_drafts().unwrap()[0].draft.body, "Noch geheimer");
        assert!(messages.only().contains("Streng geheim"));

        // Nobody has a key of the recipients: that matters for sending only.
        kastell.create_openpgp_key(&account).await.unwrap();
        kastell.upload_draft(&account, "a").await.unwrap();
        let raw = messages.only();
        for hidden in ["geheim", "Vorhaben", "zahlen.csv", "Autocrypt"] {
            assert!(!raw.contains(hidden), "{hidden} is readable: {raw}");
        }
        assert!(raw.contains("chef@example.org"), "Bcc is not forgotten");
        let opened = opened(&kastell, &account, &raw);
        assert!(opened.encrypted);
        assert_eq!(opened.text.as_deref().map(str::trim_end), Some("Noch geheimer"));
        assert_eq!(opened.subject.as_deref(), Some("Vorhaben"));
        assert_eq!(opened.attachments[0].name, "zahlen.csv");
        assert_eq!(opened.attachments[0].data, b"geheim;1");
        assert!(kastell.store().local_drafts().unwrap().is_empty());
    }

    /// Encryption is switched on and off again: the file comes along, though
    /// the copy it was a part of is gone.
    #[tokio::test]
    async fn attachments_survive_switching_encryption() {
        let messages = Messages::default();
        let (_server, kastell, account) = setup(&messages).await;
        kastell.create_openpgp_key(&account).await.unwrap();
        let file = attachment();
        let mut draft = Draft { attachments: vec![file], ..text("Eins") };
        for (version, encrypt) in [false, true, false, true].into_iter().enumerate() {
            draft.encrypt = encrypt;
            kastell.keep_draft(&account, "a", version as u64, &draft).unwrap();
            kastell.upload_draft(&account, "a").await.unwrap();
            assert_eq!(messages.only().contains("a.csv"), !encrypt);
        }
        assert_eq!(opened(&kastell, &account, &messages.only()).attachments[0].data, b"a;b");
    }

    /// Attachments that only this device has come back after a restart.
    #[tokio::test]
    async fn attachments_of_kept_drafts_survive_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("kastell.db");
        let messages = Messages::default();
        let (_server, _, account) = setup(&messages).await;
        messages.fail(Some(403));
        {
            let kastell = kastell(Store::open(&file).unwrap(), &account);
            let attachments = vec![attachment()];
            let draft = Draft { attachments, ..text("Mit Anlage") };
            kastell.keep_draft(&account, "a", 1, &draft).unwrap();
            assert!(kastell.upload_draft(&account, "a").await.is_err());
        }
        messages.fail(None);
        let kastell = kastell(Store::open(&file).unwrap(), &account);
        assert_eq!(kastell.reopen_draft("a").unwrap().unwrap().body, "Mit Anlage");
        assert!(kastell.kept_drafts().unwrap().is_empty(), "a pane shows it");
        kastell.leave_draft("a");
        kastell.upload_kept_drafts(&account).await;
        let raw = messages.only();
        assert!(raw.contains("Mit Anlage") && raw.contains("a.csv"));
        assert_eq!(kastell.reopen_draft("a").unwrap(), None);
    }

    /// The id of `a.csv` as a part of a message on the server.
    fn csv_in(messages: &Messages, id: &str) -> String {
        use crate::backend::imap::convert::{parse_blob_id, part_blob_id, part_content};
        let stored = messages.stored.lock().unwrap();
        let is_csv =
            |blob: &String| part_content(&stored[id], parse_blob_id(blob).1.unwrap()).as_deref() == Some(b"a;b");
        (0..4).map(|part| part_blob_id(id, part)).find(is_csv).expect("the attachment")
    }

    /// Whatever becomes of a draft, its files do not stay in memory.
    #[tokio::test]
    async fn attachments_leave_memory_with_their_draft() {
        let messages = Messages::default();
        let (_server, kastell, account) = setup(&messages).await;
        let write = |key: &str| {
            kastell.begin_draft(key);
            let draft = Draft { attachments: vec![attachment()], ..text("Mit Anlage") };
            kastell.keep_draft(&account, key, 1, &draft).unwrap();
            assert_eq!(kastell.attachments_in_memory(), 3);
            draft
        };
        for undo_secs in [0, 30] {
            let draft = write("sent");
            kastell.send_draft(&account, &format!("sent{undo_secs}"), 1, &draft, undo_secs).await.unwrap();
            drop(draft);
            assert_eq!(kastell.attachments_in_memory(), 0, "sent, undo time {undo_secs}");
        }

        let draft = write("discarded");
        kastell.discard_kept(&account, "discarded", None).await.unwrap();
        drop(draft);
        assert_eq!(kastell.attachments_in_memory(), 0, "discarded");

        let draft = write("saved");
        kastell.upload_draft(&account, "saved").await.unwrap();
        assert_eq!(kastell.attachments_in_memory(), 3, "the pane may save it again");
        kastell.leave_draft("saved");
        drop(draft);
        assert_eq!(kastell.attachments_in_memory(), 0, "saved on the server");

        // Without the server the file waits in the database.
        messages.fail(Some(403));
        let draft = write("kept");
        kastell.leave_draft("kept");
        drop(draft);
        assert!(kastell.upload_draft(&account, "kept").await.is_err());
        assert_eq!(kastell.attachments_in_memory(), 0, "only on this device");
        let reopened = kastell.reopen_draft("kept").unwrap().unwrap();
        assert_eq!(reopened.attachments[0].file.content(), Some(&b"a;b"[..]));
        drop(reopened);
        messages.fail(None);
        messages.stored.lock().unwrap().clear();
        kastell.leave_draft("kept");
        kastell.upload_kept_drafts(&account).await;
        assert!(messages.only().contains("a.csv"));
        assert_eq!(kastell.attachments_in_memory(), 0, "saved later");
    }

    /// "Undo send" goes back to the message as it was, with its files: new
    /// ones, and those of the saved draft that sending replaced.
    #[tokio::test]
    async fn undoing_brings_the_attachments_back() {
        let messages = Messages::default();
        let (_server, kastell, account) = setup(&messages).await;
        let new = Draft { attachments: vec![attachment()], ..text("Eins") };
        kastell.keep_draft(&account, "first", 1, &new).unwrap();
        let saved = kastell.upload_draft(&account, "first").await.unwrap().unwrap();
        drop(new);
        let mut opened = Draft {
            attachments: vec![Attachment::new(csv_in(&messages, &saved), "a.csv", "text/csv", 3), attachment()],
            saved_as: Some(saved),
            ..text("Zwei")
        };
        kastell.share_files(&account, &mut opened);

        let undo = opened.clone();
        let sent = kastell.send_draft(&account, "second", 1, &opened, 30).await.unwrap();
        drop(opened);
        assert_eq!(kastell.attachments_in_memory(), 6, "both can still be needed");
        kastell.cancel_send(&account, &sent).await.unwrap();
        let back = Draft { saved_as: Some(sent.email_id), ..undo };
        kastell.keep_draft(&account, "third", 1, &back).unwrap();
        kastell.upload_draft(&account, "third").await.unwrap();
        assert_eq!(messages.only().matches("filename=\"a.csv\"").count(), 2, "{}", messages.only());
        drop(back);
        assert_eq!(kastell.attachments_in_memory(), 0);
    }

    /// A draft is opened again while its last save still runs, which
    /// deletes the copy the new pane has its files from.
    #[tokio::test]
    async fn a_draft_opened_during_its_last_save_keeps_its_files() {
        let messages = Messages::slow();
        let (_server, kastell, account) = setup(&messages).await;
        let draft = Draft { attachments: vec![attachment()], ..text("Eins") };
        kastell.keep_draft(&account, "0", 1, &draft).unwrap();
        let saved = kastell.upload_draft(&account, "0").await.unwrap().unwrap();
        let open = || {
            let attachments = vec![Attachment::new(csv_in(&messages, &saved), "a.csv", "text/csv", 3)];
            let mut draft = Draft { attachments, saved_as: Some(saved.clone()), ..text("Zwei") };
            kastell.share_files(&account, &mut draft);
            draft
        };
        let first = open();
        kastell.keep_draft(&account, "a", 1, &first).unwrap();
        let saving = start_save(&kastell, &account).await;
        drop(first);
        let second = open();
        saving.await.unwrap().unwrap();
        assert!(!messages.stored.lock().unwrap().contains_key(&saved), "the old copy is gone");
        kastell.keep_draft(&account, "b", 1, &second).unwrap();
        kastell.upload_draft(&account, "b").await.unwrap();
        let stored = messages.stored.lock().unwrap();
        assert!(stored.values().all(|raw| String::from_utf8_lossy(raw).contains("a.csv")));
    }

    /// Kastell on a database file, and a second connection to it that can put
    /// things in its way.
    fn on_disk(account: &Account) -> (tempfile::TempDir, Arc<Kastell>, rusqlite::Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        let kastell = kastell(Store::open(&path).unwrap(), account);
        (dir, kastell, rusqlite::Connection::open(&path).unwrap())
    }

    /// A message that is sent must not look unsent, or the user sends it
    /// again.
    #[tokio::test]
    async fn a_sent_message_is_sent_even_if_its_draft_stays() {
        let messages = Messages::default();
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(messages.clone()).mount(&server).await;
        let account = account(&server.uri());
        let (_dir, kastell, database) = on_disk(&account);
        let refuse = "CREATE TRIGGER refuse BEFORE DELETE ON local_drafts BEGIN SELECT RAISE(ABORT, 'full'); END";
        database.execute_batch(refuse).unwrap();
        kastell.send_draft(&account, "a", 1, &text("Eins"), 0).await.unwrap();
        kastell.leave_draft("a");
        assert!(kastell.kept_drafts().is_err(), "not shown as a draft that was never sent");
        database.execute_batch("DROP TRIGGER refuse").unwrap();
        assert!(kastell.kept_drafts().unwrap().is_empty());
        assert!(kastell.store().local_drafts().unwrap().is_empty());
    }
}
